//! Built-in dashboards, created on first start. They are ordinary documents:
//! edit or delete them freely (a deleted one is not recreated).

use crate::app::App;
use anyhow::Result;
use serde_json::{json, Value as J};

const VERSION: &str = "5";

fn w(id: &str, kind: &str, title: &str, l: [i64; 4], query: J, display: J) -> J {
    json!({"id": id, "type": kind, "title": title, "layout": {"x": l[0], "y": l[1], "w": l[2], "h": l[3]}, "query": query, "display": display})
}
fn s(key: &str, dataset: &str, agg: &str, field: Option<&str>, filter: &str, label: &str) -> J {
    json!({"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": filter, "label": label})
}
fn q(shape: &str, series: Vec<J>) -> J {
    json!({"shape": shape, "series": series})
}
fn with(mut q: J, extra: J) -> J {
    for (k, v) in extra.as_object().unwrap() {
        q[k] = v.clone();
    }
    q
}

fn web() -> J {
    let site = json!({"filter": "site:$site"});
    let ev = |shape: &str, series: Vec<J>, extra: J| with(with(q(shape, series), site.clone()), extra);
    let top = |id: &str, title: &str, field: &str, l: [i64; 4], kind: &str| {
        w(id, kind, title, l, ev("table", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors")], json!({"group_by": [field], "limit": 10})), json!({"unit": "short"}))
    };
    json!({
        "id": "web-overview", "title": "Web overview", "description": "Who is visiting, where they come from and what they look at.", "tags": ["web"],
        "time": {"range": "24h"}, "refresh_ms": 10000,
        "variables": [{"name": "site", "dataset": "events", "field": "site", "value": "*"}],
        "widgets": [
            w("v1", "value", "Visitors", [0, 0, 2, 2], ev("scalar", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors")], json!({"compare": "previous"})), json!({"unit": "short", "sparkline": true})),
            w("v2", "value", "Pageviews", [2, 0, 2, 2], ev("scalar", vec![s("a", "events", "count", None, "name:pageview", "Pageviews")], json!({"compare": "previous"})), json!({"unit": "short", "sparkline": true})),
            w("v3", "value", "Views per visitor", [4, 0, 2, 2], ev("scalar", vec![s("a", "events", "count", None, "name:pageview", ""), s("b", "events", "uniq", None, "name:pageview", "")], json!({"formulas": [{"expr": "a / b", "label": "Views per visitor"}], "compare": "previous"})), json!({"decimals": 2})),
            w("v4", "value", "Bounce rate", [6, 0, 2, 2], ev("scalar", vec![s("a", "sessions", "avg", Some("bounce"), "", "")], json!({"formulas": [{"expr": "a * 100", "label": "Bounce rate"}], "compare": "previous"})), json!({"unit": "%", "decimals": 1, "invert": true})),
            w("v5", "value", "Visit duration", [8, 0, 2, 2], ev("scalar", vec![s("a", "sessions", "avg", Some("duration_ms"), "", "Visit duration")], json!({"compare": "previous"})), json!({"unit": "ms"})),
            w("v6", "value", "Sessions", [10, 0, 2, 2], ev("scalar", vec![s("a", "sessions", "count", None, "", "Sessions")], json!({"compare": "previous"})), json!({"unit": "short"})),
            w("t1", "timeseries", "Visitors and pageviews", [0, 2, 8, 4], ev("timeseries", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors"), s("b", "events", "count", None, "name:pageview", "Pageviews")], json!({"compare": "previous"})), json!({"style": "area", "unit": "short"})),
            w("g1", "geomap", "Visitors by country", [8, 2, 4, 4], ev("table", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors")], json!({"group_by": ["country"], "limit": 250})), json!({"unit": "short"})),
            w("p1", "table", "Top pages", [0, 6, 6, 4], ev("table", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors"), s("b", "events", "count", None, "name:pageview", "Views")], json!({"group_by": ["path"], "limit": 12})), json!({"unit": "short"})),
            top("s1", "Sources", "source", [6, 6, 3, 4], "toplist"),
            w("c1", "pie", "Channels", [9, 6, 3, 4], ev("table", vec![s("a", "sessions", "count", None, "", "Sessions")], json!({"group_by": ["channel"], "limit": 8})), json!({})),
            w("t2", "timeseries", "Visitors by source", [0, 10, 6, 4], ev("timeseries", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors")], json!({"group_by": ["source"], "limit": 6})), json!({"style": "bars", "stacked": true, "unit": "short"})),
            w("d1", "pie", "Devices", [6, 10, 2, 4], ev("table", vec![s("a", "events", "uniq", None, "name:pageview", "Visitors")], json!({"group_by": ["device"], "limit": 6})), json!({})),
            top("b1", "Browsers", "browser", [8, 10, 2, 4], "toplist"),
            top("o1", "Operating systems", "os", [10, 10, 2, 4], "toplist"),
            top("ci", "Cities", "city", [0, 14, 3, 4], "toplist"),
            w("en", "table", "Entry pages", [3, 14, 5, 4], ev("table", vec![with(s("a", "sessions", "count", None, "", "Sessions"), json!({"show": true})), s("b", "sessions", "avg", Some("bounce"), "", ""), with(s("c", "sessions", "avg", Some("duration_ms"), "", "Avg duration"), json!({"show": true}))], json!({"group_by": ["entry_path"], "limit": 10, "formulas": [{"expr": "b * 100", "label": "Bounce %"}]})), json!({"unit": "short", "columns": {"c": {"unit": "ms"}, "f0": {"unit": "%", "decimals": 1}}})),
            top("ca", "Campaigns", "utm_campaign", [8, 14, 2, 4], "toplist"),
            top("rf", "Referrers", "referrer_host", [10, 14, 2, 4], "toplist"),
        ]
    })
}

/// Everything here is either one of the tracker's own events (`pageview`, `engage`,
/// `outbound`, `download`, `js_error`, `web_vital`) or "whatever custom events exist":
/// it reads sensibly on any site. Widgets built on a particular product's event
/// names belong in a dashboard of the user's own (see `demo()` for the pattern).
fn product() -> J {
    let site = json!({"filter": "site:$site"});
    let ev = |shape: &str, series: Vec<J>, extra: J| with(with(q(shape, series), site.clone()), extra);
    let custom = "-name:(pageview OR engage OR web_vital OR js_error)";
    let val = |id: &str, title: &str, filter: &str, x: i64, invert: bool| w(id, "value", title, [x, 0, 2, 2], ev("scalar", vec![s("a", "events", "count", None, filter, title)], json!({"compare": "previous"})), json!({"unit": "short", "sparkline": true, "invert": invert}));
    let by_prop = |id: &str, title: &str, name: &str, prop: &str, label: &str, l: [i64; 4]| w(id, "toplist", title, l, ev("table", vec![s("a", "events", "count", None, &format!("name:{name}"), label)], json!({"group_by": [prop], "limit": 10})), json!({"unit": "short"}));
    json!({
        "id": "product", "title": "Events and engagement", "description": "What people do beyond viewing pages: your custom events, signed-in users, engaged time, outbound links, downloads, JavaScript errors and web vitals.", "tags": ["product"],
        "time": {"range": "7d"}, "refresh_ms": 30000,
        "variables": [{"name": "site", "dataset": "events", "field": "site", "value": "*"}],
        "widgets": [
            val("v1", "Custom events", custom, 0, false),
            w("v2", "value", "Signed-in users", [2, 0, 2, 2], ev("scalar", vec![s("a", "events", "uniq", Some("user_id"), "user_id:*", "Signed-in users")], json!({"compare": "previous"})), json!({"unit": "short"})),
            w("v3", "value", "Engaged time per visitor", [4, 0, 2, 2], ev("scalar", vec![s("a", "events", "sum", Some("duration_ms"), "name:engage", ""), s("b", "events", "uniq", None, "name:pageview", "")], json!({"formulas": [{"expr": "a / b", "label": "Engaged time per visitor"}], "compare": "previous"})), json!({"unit": "ms"})),
            val("v4", "Outbound clicks", "name:outbound", 6, false),
            val("v5", "Downloads", "name:download", 8, false),
            val("v6", "JavaScript errors", "name:js_error", 10, true),
            w("t1", "timeseries", "Activity by event", [0, 2, 7, 5], ev("timeseries", vec![s("a", "events", "count", None, custom, "Events")], json!({"group_by": ["name"], "limit": 8})), json!({"style": "bars", "stacked": true, "unit": "short"})),
            w("e1", "table", "Events", [7, 2, 5, 5], ev("table", vec![s("a", "events", "count", None, "-name:(pageview OR engage OR web_vital)", "Count"), s("b", "events", "uniq", None, "-name:(pageview OR engage OR web_vital)", "Visitors")], json!({"group_by": ["name"], "limit": 15})), json!({"unit": "short"})),
            w("p1", "table", "Engagement by page", [0, 7, 5, 4], ev("table", vec![s("a", "events", "sum", Some("duration_ms"), "name:engage", "Engaged time"), s("b", "events", "avg", Some("scroll"), "name:engage", "Avg scroll %")], json!({"group_by": ["path"], "limit": 10})), json!({"decimals": 0, "columns": {"a": {"unit": "ms"}, "b": {"unit": "%"}}})),
            w("p5", "timeseries", "Signed-in users", [5, 7, 4, 4], ev("timeseries", vec![s("a", "events", "uniq", Some("user_id"), "user_id:*", "Active users")], json!({})), json!({"style": "area", "unit": "short"})),
            w("p6", "pie", "Platform", [9, 7, 3, 4], ev("table", vec![s("a", "events", "uniq", None, "", "Visitors")], json!({"group_by": ["platform"], "limit": 6})), json!({})),
            // an average per metric, because that is what the property rollup answers without scanning raw rows
            w("wv", "table", "Web vitals (LCP and INP in ms, CLS unitless)", [0, 11, 4, 4], ev("table", vec![s("a", "events", "avg", Some("value"), "name:web_vital", "Average"), s("b", "events", "count", None, "name:web_vital", "Samples")], json!({"group_by": ["props.metric"], "limit": 5})), json!({"decimals": 2, "columns": {"b": {"unit": "short", "decimals": 0}}})),
            by_prop("ob", "Outbound links", "outbound", "props.url", "Clicks", [4, 11, 3, 4]),
            by_prop("dl", "Downloads", "download", "props.url", "Downloads", [7, 11, 2, 4]),
            by_prop("je", "JavaScript errors", "js_error", "props.message", "Errors", [9, 11, 3, 4]),
        ]
    })
}

fn services() -> J {
    let svc = json!({"filter": "service:$service"});
    let rq = |shape: &str, series: Vec<J>, extra: J| with(with(q(shape, series), svc.clone()), extra);
    json!({
        "id": "services", "title": "Services", "description": "Request rate, errors and latency of your services, the calls they make to other systems, logs and uptime. Fed by /api/ingest/requests and /api/ingest/logs, or by OpenTelemetry (server spans, client spans, log records).", "tags": ["infra"],
        "time": {"range": "4h"}, "refresh_ms": 5000,
        "variables": [{"name": "service", "dataset": "requests", "field": "service", "value": "*"}],
        "widgets": [
            w("v1", "value", "Requests / s", [0, 0, 2, 2], rq("scalar", vec![s("a", "requests", "rate", None, "kind:http", "Requests / s")], json!({"compare": "previous"})), json!({"decimals": 1, "sparkline": true})),
            w("v2", "value", "Error rate", [2, 0, 2, 2], rq("scalar", vec![s("a", "requests", "count", None, "kind:http status_class:5xx", ""), s("b", "requests", "count", None, "kind:http", "")], json!({"formulas": [{"expr": "a / b * 100", "label": "Error rate"}], "compare": "previous"})), json!({"unit": "%", "decimals": 2, "invert": true})),
            w("v3", "value", "p50 latency", [4, 0, 2, 2], rq("scalar", vec![s("a", "requests", "p50", Some("duration_ms"), "kind:http", "p50")], json!({"compare": "previous"})), json!({"unit": "ms", "invert": true})),
            w("v4", "value", "p95 latency", [6, 0, 2, 2], rq("scalar", vec![s("a", "requests", "p95", Some("duration_ms"), "kind:http", "p95")], json!({"compare": "previous"})), json!({"unit": "ms", "invert": true})),
            w("v5", "value", "p99 latency", [8, 0, 2, 2], rq("scalar", vec![s("a", "requests", "p99", Some("duration_ms"), "kind:http", "p99")], json!({"compare": "previous"})), json!({"unit": "ms", "invert": true})),
            w("up", "uptime", "Uptime", [10, 0, 2, 4], json!({}), json!({})),
            w("t1", "timeseries", "Requests by status", [0, 2, 5, 4], rq("timeseries", vec![s("a", "requests", "rate", None, "kind:http", "req/s")], json!({"group_by": ["status_class"]})), json!({"style": "bars", "stacked": true, "unit": "short"})),
            w("t2", "timeseries", "Latency", [5, 2, 5, 4], rq("timeseries", vec![s("a", "requests", "p50", Some("duration_ms"), "kind:http", "p50"), s("b", "requests", "p95", Some("duration_ms"), "kind:http", "p95"), s("c", "requests", "p99", Some("duration_ms"), "kind:http", "p99")], json!({})), json!({"style": "line", "unit": "ms"})),
            w("r1", "table", "Routes", [0, 6, 7, 5], rq("table", vec![s("a", "requests", "count", None, "kind:http", "Requests"), s("b", "requests", "avg", Some("duration_ms"), "kind:http", "Avg ms"), s("c", "requests", "p95", Some("duration_ms"), "kind:http", "p95 ms"), s("d", "requests", "count", None, "kind:http status_class:5xx", "5xx")], json!({"group_by": ["method", "route"], "limit": 25})), json!({"decimals": 1, "columns": {"b": {"unit": "ms"}, "c": {"unit": "ms"}}})),
            w("t3", "timeseries", "Errors by route", [7, 6, 5, 5], rq("timeseries", vec![s("a", "requests", "count", None, "status_class:5xx", "5xx")], json!({"group_by": ["route"], "limit": 6})), json!({"style": "bars", "stacked": true})),
            w("vd", "table", "Outbound calls (vendors, databases)", [0, 11, 5, 4], rq("table", vec![s("a", "requests", "count", None, "kind:vendor", "Calls"), s("b", "requests", "p95", Some("duration_ms"), "kind:vendor", "p95 ms"), s("c", "requests", "count", None, "kind:vendor status_class:5xx", "Failed")], json!({"group_by": ["route"], "limit": 12})), json!({"decimals": 0})),
            w("l1", "timeseries", "Log lines by level", [5, 11, 4, 4], q("timeseries", vec![s("a", "logs", "count", None, "", "Lines")]).as_object().map(|o| { let mut o = o.clone(); o.insert("group_by".into(), json!(["level"])); J::Object(o) }).unwrap(), json!({"style": "bars", "stacked": true})),
            w("l2", "stream", "Errors and warnings", [9, 11, 3, 4], json!({"dataset": "logs", "filter": "level:(error OR warn)"}), json!({})),
        ]
    })
}

fn infra() -> J {
    let m = |id: &str, title: &str, metric: &str, l: [i64; 4], unit: &str, agg: &str| {
        w(id, "timeseries", title, l, with(q("timeseries", vec![s("a", "metrics", agg, Some("value"), &format!("name:{metric}"), title)]), json!({"group_by": ["host"], "filter": "host:$host"})), json!({"style": "line", "unit": unit}))
    };
    json!({
        "id": "infrastructure", "title": "Infrastructure", "description": "Host metrics from `featherstat agent` (or anything that posts the same system.* names to /api/ingest/metrics).", "tags": ["infra"],
        "time": {"range": "4h"}, "refresh_ms": 10000,
        "variables": [{"name": "host", "dataset": "metrics", "field": "host", "value": "*"}],
        "widgets": [
            w("v1", "value", "Hosts reporting", [0, 0, 3, 2], json!({"shape": "scalar", "series": [s("a", "metrics", "uniq", Some("host"), "name:system.cpu.user", "Hosts")]}), json!({})),
            w("v2", "value", "CPU (avg)", [3, 0, 3, 2], with(q("scalar", vec![s("a", "metrics", "avg", Some("value"), "name:system.cpu.user", "CPU")]), json!({"filter": "host:$host", "compare": "previous"})), json!({"unit": "%", "decimals": 1, "sparkline": true, "invert": true})),
            w("v3", "value", "Memory (avg)", [6, 0, 3, 2], with(q("scalar", vec![s("a", "metrics", "avg", Some("value"), "name:system.mem.used_pct", "Memory")]), json!({"filter": "host:$host", "compare": "previous"})), json!({"unit": "%", "decimals": 1, "sparkline": true, "invert": true})),
            w("v4", "value", "Disk (max)", [9, 0, 3, 2], with(q("scalar", vec![s("a", "metrics", "max", Some("value"), "name:system.disk.used_pct", "Disk")]), json!({"filter": "host:$host"})), json!({"unit": "%", "decimals": 1, "invert": true})),
            m("c1", "CPU user %", "system.cpu.user", [0, 2, 6, 4], "%", "avg"),
            m("c2", "Memory used %", "system.mem.used_pct", [6, 2, 6, 4], "%", "avg"),
            m("c3", "Load (1 min)", "system.load.1", [0, 6, 4, 4], "", "avg"),
            m("c4", "Network in", "system.net.rx_bytes", [4, 6, 4, 4], "bytes", "avg"),
            m("c5", "Network out", "system.net.tx_bytes", [8, 6, 4, 4], "bytes", "avg"),
            m("c6", "Disk used %", "system.disk.used_pct", [0, 10, 6, 4], "%", "max"),
            m("c7", "Load (5 min)", "system.load.5", [6, 10, 6, 4], "", "avg"),
        ]
    })
}

fn own() -> J {
    let m = |id: &str, title: &str, metric: &str, l: [i64; 4], unit: &str, agg: &str| {
        w(id, "timeseries", title, l, q("timeseries", vec![s("a", "metrics", agg, Some("value"), &format!("name:{metric}"), title)]), json!({"style": "line", "unit": unit}))
    };
    json!({
        "id": "featherstat", "title": "Featherstat itself", "description": "How fast this service answers and how much it is ingesting.", "tags": ["meta"],
        "time": {"range": "1h"}, "refresh_ms": 10000, "variables": [],
        "widgets": [
            w("v1", "value", "Answers under 10 ms", [0, 0, 3, 2], q("scalar", vec![s("a", "metrics", "avg", Some("value"), "name:featherstat.query.under_10ms_pct", "Under 10 ms")]), json!({"unit": "%", "decimals": 1, "sparkline": true})),
            w("v2", "value", "p95 answer time", [3, 0, 3, 2], q("scalar", vec![s("a", "metrics", "avg", Some("value"), "name:featherstat.query.p95_ms", "p95")]), json!({"unit": "ms", "decimals": 2, "sparkline": true, "invert": true})),
            w("v3", "value", "Rows ingested / s", [6, 0, 3, 2], q("scalar", vec![s("a", "metrics", "avg", Some("value"), "name:featherstat.ingest.rows_per_s", "rows/s")]), json!({"decimals": 1, "sparkline": true})),
            w("v4", "value", "Database size", [9, 0, 3, 2], q("scalar", vec![s("a", "metrics", "max", Some("value"), "name:featherstat.db.bytes", "Size")]), json!({"unit": "bytes"})),
            w("t1", "timeseries", "Answer time", [0, 2, 6, 4], q("timeseries", vec![s("a", "metrics", "avg", Some("value"), "name:featherstat.query.p50_ms", "p50"), s("b", "metrics", "max", Some("value"), "name:featherstat.query.p95_ms", "p95")]), json!({"style": "line", "unit": "ms"})),
            m("t2", "Queries answered / s", "featherstat.query.per_s", [6, 2, 6, 4], "", "avg"),
            m("t3", "Rows ingested / s", "featherstat.ingest.rows_per_s", [0, 6, 6, 4], "", "avg"),
            m("t4", "Active visitors", "featherstat.live.visitors", [6, 6, 6, 4], "", "max"),
        ]
    })
}

pub fn install(app: &App) -> Result<()> {
    if app.db.kv_get("defaults").as_deref() == Some(VERSION) {
        return Ok(());
    }
    let first = app.db.kv_get("defaults").is_none();
    for d in [web(), product(), services(), infra(), own()] {
        let id = d["id"].as_str().unwrap().to_string();
        // on upgrade, built-ins the user has not touched are refreshed; missing ones stay deleted
        let existing = crate::meta::load(app, &id)?;
        let untouched = existing.as_ref().map(|e| e.get("builtin").and_then(|b| b.as_str()).is_some()).unwrap_or(false);
        if (first && existing.is_none()) || untouched {
            let mut d = d;
            d["builtin"] = json!(VERSION);
            crate::meta::store(app, &id, d)?;
        }
    }
    app.db.kv_set("defaults", VERSION)?;
    Ok(())
}

/// The one dashboard that is about a particular product: the example SaaS app
/// that `featherstat seed` and tools/simulate.mjs generate. It is installed with
/// the demo data (by `seed`, and by the simulator through the API), never for a
/// site of the user's own, and it is an ordinary document from then on.
pub fn demo() -> J {
    serde_json::from_str(include_str!("demo_dashboard.json")).expect("src/demo_dashboard.json")
}

pub fn install_demo(app: &App) -> Result<()> {
    let d = demo();
    let id = d["id"].as_str().unwrap().to_string();
    if crate::meta::load(app, &id)?.is_none() {
        crate::meta::store(app, &id, d)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filters(d: &J) -> Vec<String> {
        let mut out = Vec::new();
        for w in d["widgets"].as_array().unwrap() {
            let q = &w["query"];
            for f in [&q["filter"]].into_iter().chain(q["series"].as_array().into_iter().flatten().map(|s| &s["filter"])).chain(q["steps"].as_array().into_iter().flatten().map(|s| &s["filter"])) {
                out.push(f.as_str().unwrap_or("").to_string());
            }
            for g in q["group_by"].as_array().into_iter().flatten() {
                out.push(format!("group_by {}", g.as_str().unwrap_or("")));
            }
        }
        out
    }

    /// The built-ins must work for any site: no event name, route or metric that only the demo data has.
    #[test]
    fn builtins_use_only_standard_vocabulary() {
        let demo_only = ["signup", "login", "project_created", "report_viewed", "invite_sent", "checkout_started", "upgrade", "name:search", "name:export", "props.plan", "props.kind", "props.scope", "props.method", "Stripe", "queue.depth", "db.pool", "jvm.", "/app/", "/api/v1", "listing", "acme"];
        for d in [web(), product(), services(), infra(), own()] {
            for f in filters(&d) {
                for word in demo_only {
                    assert!(!f.contains(word), "built-in dashboard '{}' depends on demo vocabulary: {f}", d["id"]);
                }
            }
        }
    }

    #[test]
    fn dashboards_are_well_formed() {
        for d in [web(), product(), services(), infra(), own(), demo()] {
            let mut ids = std::collections::HashSet::new();
            for w in d["widgets"].as_array().unwrap() {
                assert!(ids.insert(w["id"].as_str().unwrap().to_string()), "duplicate widget id in {}", d["id"]);
                let l = &w["layout"];
                assert!(l["x"].as_i64().unwrap() + l["w"].as_i64().unwrap() <= 12, "{} / {} is wider than the grid", d["id"], w["id"]);
                for f in filters(&w_as_dashboard(w)) {
                    if !f.starts_with("group_by ") {
                        crate::filter::parse(&f.replace("$site", "*").replace("$service", "*").replace("$host", "*")).unwrap_or_else(|e| panic!("{} / {}: {f}: {e}", d["id"], w["id"]));
                    }
                }
            }
        }
        assert!(demo()["title"].as_str().unwrap().starts_with("Demo"));
    }

    fn w_as_dashboard(w: &J) -> J {
        json!({"widgets": [w]})
    }
}
