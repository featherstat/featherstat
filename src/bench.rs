//! `featherstat bench`: asks a running server the questions dashboards and
//! people ask — every widget kind over every time range — and reports how
//! long the answers took, cold and as a live dashboard would refresh them.
//! Also home of the self-metrics the server records about itself.

use crate::app::{now_ms, App};
use crate::ingest::METRICS;
use anyhow::{anyhow, Result};
use serde_json::{json, Value as J};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Instant;

#[derive(clap::Args)]
pub struct BenchArgs {
    /// The server to measure
    #[arg(long, default_value = "http://localhost:7700")]
    url: String,
    /// How many times the whole mix is re-asked as a live refresh
    #[arg(long, default_value_t = 3)]
    rounds: usize,
    /// Write every measurement to this JSON file
    #[arg(long)]
    out: Option<String>,
    /// An API key with the admin scope, when the server has accounts (Settings → API keys)
    #[arg(long, env = "FEATHERSTAT_TOKEN", hide_env_values = true)]
    token: Option<String>,
    /// Only time ranges up to this many days
    #[arg(long, default_value_t = 90)]
    max_days: i64,
}

struct Tpl {
    name: &'static str,
    /// dashboard = what a saved widget asks; adhoc = exploratory questions no rollup was built for
    class: &'static str,
    q: J,
}

fn s(dataset: &str, agg: &str, field: Option<&str>, filter: &str) -> J {
    json!({"key": "a", "dataset": dataset, "agg": agg, "field": field, "filter": filter})
}
fn sk(key: &str, dataset: &str, agg: &str, field: Option<&str>, filter: &str) -> J {
    json!({"key": key, "dataset": dataset, "agg": agg, "field": field, "filter": filter})
}

/// The product questions use the vocabulary of the demo data (`featherstat seed`, src/seed.rs):
/// change one and the other must follow, or the benchmark asks about rows that do not exist.
fn templates() -> Vec<Tpl> {
    let mut v = Vec::new();
    let mut add = |name: &'static str, class: &'static str, q: J| v.push(Tpl { name, class, q });
    let pv = "name:pageview";
    // ---- web analytics
    add("visitors over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "uniq", None, pv)]}));
    add("pageviews over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, pv)]}));
    add("visitors + pageviews vs previous", "dashboard", json!({"shape": "timeseries", "series": [sk("a", "events", "uniq", None, pv), sk("b", "events", "count", None, pv)], "compare": "previous"}));
    add("events by name over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, "")], "group_by": ["name"], "limit": 8}));
    add("visitors by source over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "uniq", None, pv)], "group_by": ["source"], "limit": 6}));
    add("pageviews by country over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, pv)], "group_by": ["country"], "limit": 5}));
    add("pageviews by device over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, pv)], "group_by": ["device"]}));
    add("visitors (number)", "dashboard", json!({"shape": "scalar", "series": [s("events", "uniq", None, pv)], "compare": "previous"}));
    add("pageviews (number)", "dashboard", json!({"shape": "scalar", "series": [s("events", "count", None, pv)], "compare": "previous"}));
    add("views per visitor", "dashboard", json!({"shape": "scalar", "series": [sk("a", "events", "count", None, pv), sk("b", "events", "uniq", None, pv)], "formulas": [{"expr": "a / b"}]}));
    add("top pages (visitors, views)", "dashboard", json!({"shape": "table", "series": [sk("a", "events", "uniq", None, pv), sk("b", "events", "count", None, pv)], "group_by": ["path"], "limit": 12}));
    add("top sources", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["source"], "limit": 10}));
    add("countries (map)", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["country"], "limit": 250}));
    add("cities", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["city"], "limit": 10}));
    add("devices", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["device"]}));
    add("browsers", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["browser"]}));
    add("operating systems", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["os"]}));
    add("campaigns", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["utm_campaign"]}));
    add("referrers", "dashboard", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["referrer_host"]}));
    add("visitors from the US on desktop", "dashboard", json!({"shape": "timeseries", "series": [s("events", "uniq", None, "name:pageview country:US device:desktop")]}));
    add("pageviews: five EU countries, organic", "dashboard", json!({"shape": "scalar", "series": [s("events", "count", None, "name:pageview country:(DE OR FR OR NL OR ES OR IT) channel:organic")]}));
    add("report pages (wildcard)", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, "name:pageview path:/app/reports/*")]}));
    // ---- sessions
    add("bounce rate", "dashboard", json!({"shape": "scalar", "series": [s("sessions", "avg", Some("bounce"), "")], "formulas": [{"expr": "a * 100"}], "compare": "previous"}));
    add("visit duration", "dashboard", json!({"shape": "scalar", "series": [s("sessions", "avg", Some("duration_ms"), "")]}));
    add("sessions by channel over time", "dashboard", json!({"shape": "timeseries", "series": [s("sessions", "count", None, "")], "group_by": ["channel"]}));
    add("entry pages", "dashboard", json!({"shape": "table", "series": [sk("a", "sessions", "count", None, ""), sk("b", "sessions", "avg", Some("bounce"), "")], "group_by": ["entry_path"], "limit": 10}));
    // ---- product
    add("searches over time", "dashboard", json!({"shape": "timeseries", "series": [s("events", "count", None, "name:search")]}));
    add("sign-ups (number)", "dashboard", json!({"shape": "scalar", "series": [s("events", "count", None, "name:signup")], "compare": "previous"}));
    add("sign-up rate over time", "dashboard", json!({"shape": "timeseries", "series": [sk("a", "events", "count", None, "name:signup"), sk("b", "events", "uniq", None, pv)], "formulas": [{"expr": "a / b * 100"}]}));
    add("most viewed reports", "dashboard", json!({"shape": "table", "series": [sk("a", "events", "count", None, "name:report_viewed"), sk("b", "events", "uniq", None, "name:report_viewed")], "group_by": ["path"], "limit": 10}));
    add("size of reports viewed", "dashboard", json!({"shape": "timeseries", "series": [s("events", "avg", Some("value"), "name:report_viewed")]}));
    // ---- services
    add("request rate", "dashboard", json!({"shape": "timeseries", "series": [s("requests", "rate", None, "kind:http")], "group_by": ["status_class"]}));
    add("latency p50/p95/p99", "dashboard", json!({"shape": "timeseries", "series": [sk("a", "requests", "p50", Some("duration_ms"), "kind:http"), sk("b", "requests", "p95", Some("duration_ms"), "kind:http"), sk("c", "requests", "p99", Some("duration_ms"), "kind:http")]}));
    add("error rate", "dashboard", json!({"shape": "scalar", "series": [sk("a", "requests", "count", None, "kind:http status_class:5xx"), sk("b", "requests", "count", None, "kind:http")], "formulas": [{"expr": "a / b * 100"}], "compare": "previous"}));
    add("p95 latency (number)", "dashboard", json!({"shape": "scalar", "series": [s("requests", "p95", Some("duration_ms"), "kind:http")], "compare": "previous"}));
    add("routes table", "dashboard", json!({"shape": "table", "series": [sk("a", "requests", "count", None, "kind:http"), sk("b", "requests", "avg", Some("duration_ms"), "kind:http"), sk("c", "requests", "p95", Some("duration_ms"), "kind:http"), sk("d", "requests", "count", None, "kind:http status_class:5xx")], "group_by": ["method", "route"], "limit": 25}));
    add("errors by route over time", "dashboard", json!({"shape": "timeseries", "series": [s("requests", "count", None, "status_class:5xx")], "group_by": ["route"], "limit": 6}));
    add("status codes", "dashboard", json!({"shape": "table", "series": [s("requests", "count", None, "status:>=400")], "group_by": ["status"]}));
    add("log lines by level", "dashboard", json!({"shape": "timeseries", "series": [s("logs", "count", None, "")], "group_by": ["level"]}));
    add("errors logged (number)", "dashboard", json!({"shape": "scalar", "series": [s("logs", "count", None, "level:error")], "compare": "previous"}));
    // ---- infrastructure
    add("cpu by host", "dashboard", json!({"shape": "timeseries", "series": [s("metrics", "avg", Some("value"), "name:system.cpu.user")], "group_by": ["host"]}));
    add("memory by host", "dashboard", json!({"shape": "timeseries", "series": [s("metrics", "avg", Some("value"), "name:system.mem.used_pct")], "group_by": ["host"]}));
    add("max disk (number)", "dashboard", json!({"shape": "scalar", "series": [s("metrics", "max", Some("value"), "name:system.disk.used_pct")]}));
    add("uptime (number)", "dashboard", json!({"shape": "scalar", "series": [s("checks", "avg", Some("ok"), "")], "formulas": [{"expr": "a * 100"}]}));
    add("probe latency by monitor", "dashboard", json!({"shape": "timeseries", "series": [s("checks", "avg", Some("latency_ms"), "")], "group_by": ["monitor"]}));
    // ---- exploratory questions no rollup was designed for
    add("funnel-report views (property filter)", "adhoc", json!({"shape": "timeseries", "series": [s("events", "count", None, "name:report_viewed props.kind:funnel")]}));
    add("searches by scope (property group)", "adhoc", json!({"shape": "table", "series": [s("events", "count", None, "name:search")], "group_by": ["props.scope"], "limit": 10}));
    add("signed-in users (number)", "adhoc", json!({"shape": "scalar", "series": [s("events", "uniq", Some("user_id"), "user_id:*")]}));
    add("signed-in users over time", "adhoc", json!({"shape": "timeseries", "series": [s("events", "uniq", Some("user_id"), "user_id:*")]}));
    add("large reports viewed by city", "adhoc", json!({"shape": "table", "series": [s("events", "count", None, "name:report_viewed value:>20000")], "group_by": ["city"], "limit": 10}));
    add("visitors by city + browser", "adhoc", json!({"shape": "table", "series": [s("events", "uniq", None, pv)], "group_by": ["city", "browser"], "limit": 15}));
    add("log search: timeout", "adhoc", json!({"shape": "timeseries", "series": [s("logs", "count", None, "timeout")]}));
    add("p99 of slow search requests by host", "adhoc", json!({"shape": "table", "series": [s("requests", "p99", Some("duration_ms"), "route:/api/v1/search duration_ms:>50")], "group_by": ["host"]}));
    add("median scroll depth by path", "adhoc", json!({"shape": "table", "series": [s("events", "p50", Some("scroll"), "name:engage")], "group_by": ["path"], "limit": 10}));
    v
}

#[derive(Clone)]
struct Sample {
    pass: String,
    class: &'static str,
    range: &'static str,
    name: &'static str,
    server_ms: f64,
    trip_ms: f64,
    source: String,
    error: Option<String>,
}

fn pct(v: &mut Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() as f64 - 1.0) * p).round() as usize]
}

fn line(label: &str, s: &[&Sample]) -> String {
    let mut ms: Vec<f64> = s.iter().map(|x| x.server_ms).collect();
    let mut trip: Vec<f64> = s.iter().map(|x| x.trip_ms).collect();
    let n = ms.len();
    if n == 0 {
        return format!("{label:<34} (none)");
    }
    let under = ms.iter().filter(|m| **m < 10.0).count() as f64 / n as f64 * 100.0;
    let under_trip = trip.iter().filter(|m| **m < 10.0).count() as f64 / n as f64 * 100.0;
    format!(
        "{label:<34} n={n:<5} <10ms {under:>5.1}%   p50 {:>6.2}  p95 {:>7.2}  p99 {:>7.2}  max {:>8.2}   | round trip <10ms {under_trip:>5.1}%  p95 {:>7.2}",
        pct(&mut ms, 0.5),
        pct(&mut ms, 0.95),
        pct(&mut ms, 0.99),
        pct(&mut ms, 1.0),
        pct(&mut trip, 0.95)
    )
}

pub fn run(args: &BenchArgs) -> Result<()> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    rt.block_on(async move {
        // the header marks these as deliberate requests (the server refuses state changes without it
        // or a key); the key is needed once the server has accounts
        let mut defaults = reqwest::header::HeaderMap::new();
        defaults.insert("x-featherstat-csrf", reqwest::header::HeaderValue::from_static("1"));
        if let Some(t) = &args.token {
            defaults.insert(reqwest::header::AUTHORIZATION, reqwest::header::HeaderValue::from_str(&format!("Bearer {t}"))?);
        }
        let client = reqwest::Client::builder().default_headers(defaults).build()?;
        let base = args.url.trim_end_matches('/').to_string();
        let health: J = client.get(format!("{base}/api/health")).send().await.map_err(|e| anyhow!("cannot reach {base}: {e}"))?.json().await?;
        println!("server {base}  rows: {}", health["rows"]);
        let span: J = client.post(format!("{base}/api/sql")).json(&json!({"sql": "select min(ts), max(ts), count(*) from events"})).send().await?.json().await?;
        if let Some(e) = span.get("error").and_then(|e| e.as_str()) {
            return Err(anyhow!("{base} refused the benchmark: {e}\nThis server has accounts: pass an API key with the admin scope (--token or FEATHERSTAT_TOKEN; create one in Settings → API keys)."));
        }
        let (min_ts, n_events) = (span["rows"][0][0].as_i64().unwrap_or(0), span["rows"][0][2].as_i64().unwrap_or(0));
        let now = now_ms();
        let data_days = (now - min_ts) as f64 / 86_400_000.0;
        println!("events: {n_events}  history: {data_days:.1} days\n");
        let all_ranges: [(&'static str, i64); 8] = [("15m", 15 * 60_000), ("1h", 3_600_000), ("4h", 4 * 3_600_000), ("24h", 86_400_000), ("2d", 2 * 86_400_000), ("7d", 7 * 86_400_000), ("30d", 30 * 86_400_000), ("90d", 90 * 86_400_000)];
        let ranges: Vec<(&'static str, i64)> = all_ranges.into_iter().filter(|(_, ms)| (*ms as f64) <= (data_days * 1.3 + 1.0) * 86_400_000.0 && *ms <= args.max_days * 86_400_000).collect();
        let tpls = templates();
        let tz = health["tz_offset_min"].as_i64().unwrap_or(0);
        let mut samples: Vec<Sample> = Vec::new();

        let ask = |pass: String, class: &'static str, range: &'static str, name: &'static str, q: J, span: i64| {
            let (client, base) = (client.clone(), base.clone());
            async move {
                let to = now_ms();
                let body = json!({"from": to - span, "to": to, "tz_offset_min": tz, "queries": [q]});
                let t0 = Instant::now();
                let res = client.post(format!("{base}/api/query")).json(&body).send().await;
                let (server_ms, source, error) = match res {
                    Ok(r) => match r.json::<J>().await {
                        Ok(j) => {
                            let r0 = &j["results"][0];
                            (r0["meta"]["ms"].as_f64().unwrap_or(f64::NAN), r0["meta"]["source"].as_str().unwrap_or("").to_string(), r0["error"].as_str().map(String::from).or_else(|| j["error"].as_str().map(String::from)))
                        }
                        Err(e) => (f64::NAN, String::new(), Some(e.to_string())),
                    },
                    Err(e) => (f64::NAN, String::new(), Some(e.to_string())),
                };
                Sample { pass, class, range, name, server_ms, trip_ms: t0.elapsed().as_secs_f64() * 1000.0, source, error }
            }
        };

        // cold: nothing cached, every question asked for the first time
        client.post(format!("{base}/api/admin/clear-cache")).send().await?;
        for (rname, span) in &ranges {
            for t in &tpls {
                samples.push(ask("cold".into(), t.class, rname, t.name, t.q.clone(), *span).await);
            }
        }
        // live: the same questions again and again, as an open dashboard refreshes
        for round in 1..=args.rounds {
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            for (rname, span) in &ranges {
                for t in &tpls {
                    samples.push(ask(format!("live{round}"), t.class, rname, t.name, t.q.clone(), *span).await);
                }
            }
        }

        // whole dashboards: every widget of each built-in dashboard in one request, the way
        // the UI asks — so the answers compete with each other for the machine
        let mut boards: Vec<(String, Vec<(String, J)>)> = Vec::new();
        if let Ok(resp) = client.get(format!("{base}/api/dashboards")).send().await {
            let list: J = resp.json().await.unwrap_or(J::Null);
            for d in list["dashboards"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                let id = d["id"].as_str().unwrap_or("").to_string();
                let Ok(resp) = client.get(format!("{base}/api/dashboards/{id}")).send().await else { continue };
                let doc: J = resp.json().await.unwrap_or(J::Null);
                // template variables at their default ("*" = no restriction): drop those filter terms
                let clean = |f: &J| J::String(f.as_str().unwrap_or("").split_whitespace().filter(|t| !t.contains('$')).collect::<Vec<_>>().join(" "));
                let mut qs = Vec::new();
                for w in doc["widgets"].as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
                    let mut q = w["query"].clone();
                    if !q["series"].is_array() {
                        continue;
                    }
                    q["filter"] = clean(&q["filter"]);
                    if let Some(series) = q["series"].as_array_mut() {
                        for sr in series.iter_mut() {
                            sr["filter"] = clean(&sr["filter"]);
                        }
                    }
                    q["id"] = w["id"].clone();
                    qs.push((format!("{id} / {}", w["title"].as_str().unwrap_or("")), q));
                }
                if !qs.is_empty() {
                    boards.push((id, qs));
                }
            }
        }
        client.post(format!("{base}/api/admin/clear-cache")).send().await?;
        let mut perf_keep = None;
        for round in 0..=args.rounds {
            if round > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            }
            for (rname, span) in ranges.iter().filter(|(n, _)| ["1h", "24h", "7d", "30d"].contains(n)) {
                for (_, qs) in &boards {
                    let to = now_ms();
                    let body = json!({"from": to - span, "to": to, "tz_offset_min": tz, "queries": qs.iter().map(|x| x.1.clone()).collect::<Vec<_>>()});
                    let t0 = Instant::now();
                    let Ok(resp) = client.post(format!("{base}/api/query")).json(&body).send().await else { continue };
                    let j: J = resp.json().await.unwrap_or(J::Null);
                    let trip = t0.elapsed().as_secs_f64() * 1000.0;
                    for (i, (name, _)) in qs.iter().enumerate() {
                        let r0 = &j["results"][i];
                        samples.push(Sample {
                            pass: if round == 0 { "board-cold".into() } else { format!("board-live{round}") },
                            class: "board",
                            range: rname,
                            name: Box::leak(name.clone().into_boxed_str()),
                            server_ms: r0["meta"]["ms"].as_f64().unwrap_or(f64::NAN),
                            trip_ms: trip,
                            source: r0["meta"]["source"].as_str().unwrap_or("").to_string(),
                            error: r0["error"].as_str().map(String::from),
                        });
                    }
                    perf_keep = Some(trip);
                }
            }
        }
        let _ = perf_keep;

        let errors: Vec<&Sample> = samples.iter().filter(|s| s.error.is_some()).collect();
        for e in errors.iter().take(20) {
            println!("ERROR  {} [{}] {}: {}", e.pass, e.range, e.name, e.error.as_deref().unwrap_or(""));
        }
        let ok: Vec<&Sample> = samples.iter().filter(|s| s.error.is_none() && s.server_ms.is_finite()).collect();
        let sel = |f: &dyn Fn(&Sample) -> bool| -> Vec<&Sample> { ok.iter().copied().filter(|s| f(s)).collect() };
        println!("== server-side answer time in ms (what the UI shows per widget) ==");
        println!("{}", line("ALL answers", &ok));
        println!("{}", line("  cold (first time asked)", &sel(&|s| s.pass.ends_with("cold"))));
        println!("{}", line("  live refresh", &sel(&|s| !s.pass.ends_with("cold"))));
        println!("{}", line("dashboard questions", &sel(&|s| s.class == "dashboard")));
        println!("{}", line("  cold", &sel(&|s| s.class == "dashboard" && s.pass == "cold")));
        println!("{}", line("  live refresh", &sel(&|s| s.class == "dashboard" && s.pass != "cold")));
        println!("{}", line("ad-hoc questions (no rollup)", &sel(&|s| s.class == "adhoc")));
        println!("{}", line("  cold", &sel(&|s| s.class == "adhoc" && s.pass == "cold")));
        println!("{}", line("  live refresh", &sel(&|s| s.class == "adhoc" && s.pass != "cold")));
        println!("{}", line("built-in dashboards, all widgets at once", &sel(&|s| s.class == "board")));
        println!("{}", line("  cold", &sel(&|s| s.class == "board" && s.pass == "board-cold")));
        println!("{}", line("  live refresh", &sel(&|s| s.class == "board" && s.pass != "board-cold")));
        println!("   (for these, \"round trip\" is the whole dashboard: one request, every widget)");
        println!("\n== by time range ==");
        for (rname, _) in &ranges {
            println!("{}", line(&format!("{rname} cold"), &sel(&|s| s.range == *rname && s.pass.ends_with("cold"))));
            println!("{}", line(&format!("{rname} live"), &sel(&|s| s.range == *rname && !s.pass.ends_with("cold"))));
        }
        println!("\n== slowest answers ==");
        let mut slow: Vec<&Sample> = ok.clone();
        slow.sort_by(|a, b| b.server_ms.partial_cmp(&a.server_ms).unwrap());
        for s in slow.iter().take(25) {
            println!("{:>8.2} ms  {:<11} {:<4} {:<9} {:<44} {}", s.server_ms, s.pass, s.range, s.class, s.name, s.source);
        }
        let over: Vec<&Sample> = ok.iter().copied().filter(|s| s.server_ms >= 10.0).collect();
        println!("\n{} of {} answers took 10 ms or more; {} errors", over.len(), ok.len(), errors.len());
        if let Some(path) = &args.out {
            let rows: Vec<J> = samples.iter().map(|s| json!({"pass": s.pass, "class": s.class, "range": s.range, "name": s.name, "server_ms": s.server_ms, "trip_ms": s.trip_ms, "source": s.source, "error": s.error})).collect();
            std::fs::write(path, serde_json::to_string(&rows)?)?;
            println!("wrote {path}");
        }
        Ok(())
    })
}

/// Every 10 seconds, record how this server itself is doing as ordinary metrics.
pub async fn self_metrics(app: Arc<App>) {
    let host = sysinfo::System::host_name().unwrap_or_else(|_| "localhost".into());
    let mut iv = tokio::time::interval(std::time::Duration::from_secs(10));
    let (mut last_rows, mut last_q) = (app.ingested.load(Ordering::Relaxed), 0u64);
    loop {
        iv.tick().await;
        let p = app.perf.json();
        let now = now_ms();
        let rows = app.ingested.load(Ordering::Relaxed);
        let q = p["count"].as_u64().unwrap_or(0);
        let db_bytes = std::fs::metadata(&app.db.path).map(|m| m.len()).unwrap_or(0) as f64;
        let mut list: Vec<(&str, f64)> = vec![
            ("featherstat.query.p50_ms", p["p50"].as_f64().unwrap_or(0.0)),
            ("featherstat.query.p95_ms", p["p95"].as_f64().unwrap_or(0.0)),
            ("featherstat.query.under_10ms_pct", p["under_10ms"].as_f64().unwrap_or(1.0) * 100.0),
            ("featherstat.query.per_s", q.saturating_sub(last_q) as f64 / 10.0),
            ("featherstat.ingest.rows_per_s", rows.saturating_sub(last_rows) as f64 / 10.0),
            ("featherstat.db.bytes", db_bytes),
            ("featherstat.live.visitors", app.live.active_visitors(now) as f64),
        ];
        if let Some(c) = &app.cluster {
            // an alert rule on these says when a server of the cluster is gone (docs/CLUSTER.md)
            let (ready, behind) = c.ready();
            list.push(("featherstat.cluster.ready", ready as f64));
            list.push(("featherstat.cluster.behind", behind as f64));
        }
        last_rows = rows;
        last_q = q;
        let out = list.into_iter().filter_map(|(name, value)| App::metric_row(&json!({"name": name, "value": value, "host": host, "service": "featherstat"}), now).ok()).collect();
        app.ingest(METRICS, out);
    }
}
