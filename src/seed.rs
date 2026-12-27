//! Synthetic history of an example product (a small SaaS web app), generated inside DuckDB one day at a time
//! (in time order, so the storage is laid out the way live ingest lays it out).

use crate::app::{now_ms, App};
use crate::schema::*;
use anyhow::Result;

/// Expand `(weight, sql literal)` pairs into a list literal with one slot per weight unit.
fn weighted(items: &[(u32, &str)]) -> (String, usize) {
    let mut v = Vec::new();
    for (w, s) in items {
        for _ in 0..*w {
            v.push(*s);
        }
    }
    (format!("[{}]", v.join(", ")), v.len())
}

fn pick(items: &[(u32, &str)], r: &str) -> String {
    let (list, n) = weighted(items);
    format!("{list}[1 + CAST(floor({r} * {n}) AS BIGINT)]")
}

// The example product is a small SaaS web app: marketing pages, a blog and docs,
// sign-up, the app itself (projects, reports, team, billing), served by three
// services (web, api, worker) that call a payment provider, an email provider,
// object storage and a database. Visitors come from all over the world.
// `tools/simulate.mjs` speaks the same vocabulary; the "Demo" dashboard
// (src/demo_dashboard.json) and the benchmark's question mix (bench.rs) rely on it.

pub const SITE: &str = "demo";

const GEO: &[(u32, &str)] = &[
    (8, "{'c': 'US', 'r': 'California', 'city': 'San Francisco', 'lat': 37.8, 'lng': -122.4, 'l': 'en-US'}"),
    (7, "{'c': 'US', 'r': 'New York', 'city': 'New York', 'lat': 40.7, 'lng': -74.0, 'l': 'en-US'}"),
    (4, "{'c': 'US', 'r': 'Texas', 'city': 'Austin', 'lat': 30.3, 'lng': -97.7, 'l': 'en-US'}"),
    (3, "{'c': 'US', 'r': 'Washington', 'city': 'Seattle', 'lat': 47.6, 'lng': -122.3, 'l': 'en-US'}"),
    (3, "{'c': 'US', 'r': 'Illinois', 'city': 'Chicago', 'lat': 41.9, 'lng': -87.6, 'l': 'en-US'}"),
    (2, "{'c': 'US', 'r': 'Massachusetts', 'city': 'Boston', 'lat': 42.4, 'lng': -71.1, 'l': 'en-US'}"),
    (7, "{'c': 'GB', 'r': 'England', 'city': 'London', 'lat': 51.5, 'lng': -0.1, 'l': 'en-GB'}"),
    (2, "{'c': 'GB', 'r': 'England', 'city': 'Manchester', 'lat': 53.5, 'lng': -2.2, 'l': 'en-GB'}"),
    (6, "{'c': 'DE', 'r': 'Berlin', 'city': 'Berlin', 'lat': 52.5, 'lng': 13.4, 'l': 'de-DE'}"),
    (3, "{'c': 'DE', 'r': 'Bavaria', 'city': 'Munich', 'lat': 48.1, 'lng': 11.6, 'l': 'de-DE'}"),
    (5, "{'c': 'FR', 'r': 'Île-de-France', 'city': 'Paris', 'lat': 48.9, 'lng': 2.4, 'l': 'fr-FR'}"),
    (4, "{'c': 'NL', 'r': 'North Holland', 'city': 'Amsterdam', 'lat': 52.4, 'lng': 4.9, 'l': 'nl-NL'}"),
    (5, "{'c': 'IN', 'r': 'Karnataka', 'city': 'Bengaluru', 'lat': 13.0, 'lng': 77.6, 'l': 'en-IN'}"),
    (3, "{'c': 'IN', 'r': 'Maharashtra', 'city': 'Mumbai', 'lat': 19.1, 'lng': 72.9, 'l': 'en-IN'}"),
    (4, "{'c': 'CA', 'r': 'Ontario', 'city': 'Toronto', 'lat': 43.7, 'lng': -79.4, 'l': 'en-CA'}"),
    (2, "{'c': 'CA', 'r': 'British Columbia', 'city': 'Vancouver', 'lat': 49.3, 'lng': -123.1, 'l': 'en-CA'}"),
    (4, "{'c': 'BR', 'r': 'São Paulo', 'city': 'São Paulo', 'lat': -23.6, 'lng': -46.6, 'l': 'pt-BR'}"),
    (3, "{'c': 'AU', 'r': 'New South Wales', 'city': 'Sydney', 'lat': -33.9, 'lng': 151.2, 'l': 'en-AU'}"),
    (3, "{'c': 'JP', 'r': 'Tokyo', 'city': 'Tokyo', 'lat': 35.7, 'lng': 139.7, 'l': 'ja-JP'}"),
    (3, "{'c': 'ES', 'r': 'Madrid', 'city': 'Madrid', 'lat': 40.4, 'lng': -3.7, 'l': 'es-ES'}"),
    (2, "{'c': 'SE', 'r': 'Stockholm', 'city': 'Stockholm', 'lat': 59.3, 'lng': 18.1, 'l': 'sv-SE'}"),
    (2, "{'c': 'PL', 'r': 'Mazovia', 'city': 'Warsaw', 'lat': 52.2, 'lng': 21.0, 'l': 'pl-PL'}"),
    (2, "{'c': 'SG', 'r': '', 'city': 'Singapore', 'lat': 1.3, 'lng': 103.8, 'l': 'en-SG'}"),
    (2, "{'c': 'MX', 'r': 'Mexico City', 'city': 'Mexico City', 'lat': 19.4, 'lng': -99.1, 'l': 'es-MX'}"),
    (2, "{'c': 'IT', 'r': 'Lombardy', 'city': 'Milan', 'lat': 45.5, 'lng': 9.2, 'l': 'it-IT'}"),
    (2, "{'c': 'KR', 'r': 'Seoul', 'city': 'Seoul', 'lat': 37.6, 'lng': 127.0, 'l': 'ko-KR'}"),
    (1, "{'c': 'NG', 'r': 'Lagos', 'city': 'Lagos', 'lat': 6.5, 'lng': 3.4, 'l': 'en-NG'}"),
    (1, "{'c': 'ZA', 'r': 'Gauteng', 'city': 'Johannesburg', 'lat': -26.2, 'lng': 28.0, 'l': 'en-ZA'}"),
    (1, "{'c': 'AE', 'r': 'Dubai', 'city': 'Dubai', 'lat': 25.2, 'lng': 55.3, 'l': 'en-AE'}"),
    (1, "{'c': 'IE', 'r': 'Leinster', 'city': 'Dublin', 'lat': 53.3, 'lng': -6.3, 'l': 'en-IE'}"),
    (1, "{'c': 'AR', 'r': 'Buenos Aires', 'city': 'Buenos Aires', 'lat': -34.6, 'lng': -58.4, 'l': 'es-AR'}"),
    (1, "{'c': 'TR', 'r': 'Istanbul', 'city': 'Istanbul', 'lat': 41.0, 'lng': 29.0, 'l': 'tr-TR'}"),
];

// source / channel as enrich::classify names them
const SRC: &[(u32, &str)] = &[
    (30, "{'s': 'Google', 'ch': 'organic', 'ref': 'google.com', 'us': '', 'um': '', 'uc': ''}"),
    (28, "{'s': 'Direct', 'ch': 'direct', 'ref': '', 'us': '', 'um': '', 'uc': ''}"),
    (5, "{'s': 'X', 'ch': 'social', 'ref': 'x.com', 'us': '', 'um': '', 'uc': ''}"),
    (5, "{'s': 'LinkedIn', 'ch': 'social', 'ref': 'linkedin.com', 'us': '', 'um': '', 'uc': ''}"),
    (4, "{'s': 'github.com', 'ch': 'referral', 'ref': 'github.com', 'us': '', 'um': '', 'uc': ''}"),
    (4, "{'s': 'news.ycombinator.com', 'ch': 'referral', 'ref': 'news.ycombinator.com', 'us': '', 'um': '', 'uc': ''}"),
    (3, "{'s': 'Reddit', 'ch': 'social', 'ref': 'reddit.com', 'us': '', 'um': '', 'uc': ''}"),
    (3, "{'s': 'YouTube', 'ch': 'social', 'ref': 'youtube.com', 'us': '', 'um': '', 'uc': ''}"),
    (5, "{'s': 'Google', 'ch': 'paid', 'ref': 'google.com', 'us': 'google', 'um': 'cpc', 'uc': 'brand-search'}"),
    (3, "{'s': 'LinkedIn', 'ch': 'paid', 'ref': 'linkedin.com', 'us': 'linkedin', 'um': 'paid_social', 'uc': 'spring-launch'}"),
    (4, "{'s': 'newsletter', 'ch': 'email', 'ref': '', 'us': 'newsletter', 'um': 'email', 'uc': 'product-updates'}"),
    (2, "{'s': 'Bing', 'ch': 'organic', 'ref': 'bing.com', 'us': '', 'um': '', 'uc': ''}"),
    (2, "{'s': 'DuckDuckGo', 'ch': 'organic', 'ref': 'duckduckgo.com', 'us': '', 'um': '', 'uc': ''}"),
    (1, "{'s': 'AI assistant', 'ch': 'referral', 'ref': 'chatgpt.com', 'us': '', 'um': '', 'uc': ''}"),
    (1, "{'s': 'producthunt.com', 'ch': 'referral', 'ref': 'producthunt.com', 'us': '', 'um': '', 'uc': ''}"),
];

const DEV: &[(u32, &str)] = &[
    (30, "{'d': 'desktop', 'b': 'Chrome', 'o': 'Windows', 'p': 'web'}"),
    (17, "{'d': 'desktop', 'b': 'Chrome', 'o': 'macOS', 'p': 'web'}"),
    (9, "{'d': 'desktop', 'b': 'Safari', 'o': 'macOS', 'p': 'web'}"),
    (6, "{'d': 'desktop', 'b': 'Edge', 'o': 'Windows', 'p': 'web'}"),
    (5, "{'d': 'desktop', 'b': 'Firefox', 'o': 'Windows', 'p': 'web'}"),
    (3, "{'d': 'desktop', 'b': 'Firefox', 'o': 'Linux', 'p': 'web'}"),
    (2, "{'d': 'desktop', 'b': 'Chrome', 'o': 'Linux', 'p': 'web'}"),
    (12, "{'d': 'mobile', 'b': 'Safari', 'o': 'iOS', 'p': 'web'}"),
    (11, "{'d': 'mobile', 'b': 'Chrome', 'o': 'Android', 'p': 'web'}"),
    (2, "{'d': 'mobile', 'b': 'Samsung Internet', 'o': 'Android', 'p': 'web'}"),
    (3, "{'d': 'tablet', 'b': 'Safari', 'o': 'iOS', 'p': 'web'}"),
];

// 'B' = a blog post, 'D' = a docs page (picked per session below)
const ENTRY: &[(u32, &str)] = &[(34, "'/'"), (18, "'B'"), (12, "'/pricing'"), (10, "'D'"), (10, "'/login'"), (8, "'/features'"), (4, "'/signup'"), (2, "'/changelog'"), (2, "'/about'")];

const BLOG: &str = "['how-we-cut-query-time', 'launch-week', 'dashboards-that-get-read', 'pricing-update', 'soc2-report', 'funnels-explained', 'year-in-review', 'customer-story-northwind', 'retention-cohorts', 'what-is-a-session', 'new-export-formats', 'dark-mode']";
const DOCS: &str = "['getting-started', 'install', 'api', 'projects', 'reports', 'sharing', 'billing', 'sso', 'webhooks', 'exports']";

// the tracker's own events (pageview, engage, web_vital, outbound, download, js_error)
// and what the example app records with featherstat.track(…)
const NAME: &[(u32, &str)] = &[
    (44, "'pageview'"),
    (20, "'engage'"),
    (9, "'report_viewed'"),
    (5, "'web_vital'"),
    (4, "'search'"),
    (3, "'login'"),
    (3, "'project_created'"),
    (2, "'export'"),
    (2, "'outbound'"),
    (2, "'invite_sent'"),
    (2, "'signup'"),
    (1, "'checkout_started'"),
    (1, "'upgrade'"),
    (1, "'js_error'"),
    (1, "'download'"),
];

// kind 'http': requests a service answered (for the worker, jobs it processed, the
// way OpenTelemetry consumer spans arrive). kind 'vendor': calls it made.
const ROUTE: &[(u32, &str)] = &[
    (10, "{'s': 'web', 'm': 'GET', 'r': '/', 'ms': 14.0, 'k': 'http'}"),
    (5, "{'s': 'web', 'm': 'GET', 'r': '/pricing', 'ms': 12.0, 'k': 'http'}"),
    (6, "{'s': 'web', 'm': 'GET', 'r': '/blog/:slug', 'ms': 22.0, 'k': 'http'}"),
    (5, "{'s': 'web', 'm': 'GET', 'r': '/docs/:page', 'ms': 18.0, 'k': 'http'}"),
    (9, "{'s': 'web', 'm': 'GET', 'r': '/app/*', 'ms': 9.0, 'k': 'http'}"),
    (11, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/me', 'ms': 9.0, 'k': 'http'}"),
    (8, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/projects', 'ms': 28.0, 'k': 'http'}"),
    (6, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/projects/:id', 'ms': 24.0, 'k': 'http'}"),
    (9, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/reports/:id', 'ms': 36.0, 'k': 'http'}"),
    (6, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/reports/:id/run', 'ms': 180.0, 'k': 'http'}"),
    (5, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/search', 'ms': 85.0, 'k': 'http'}"),
    (2, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/projects', 'ms': 70.0, 'k': 'http'}"),
    (2, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/auth/login', 'ms': 210.0, 'k': 'http'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/auth/signup', 'ms': 260.0, 'k': 'http'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/invites', 'ms': 48.0, 'k': 'http'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/exports', 'ms': 55.0, 'k': 'http'}"),
    (2, "{'s': 'api', 'm': 'GET', 'r': '/api/v1/billing/subscription', 'ms': 41.0, 'k': 'http'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': '/api/v1/billing/checkout', 'ms': 320.0, 'k': 'http'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': '/webhooks/stripe', 'ms': 30.0, 'k': 'http'}"),
    (2, "{'s': 'worker', 'm': 'PROCESS', 'r': 'jobs send-email', 'ms': 340.0, 'k': 'http'}"),
    (1, "{'s': 'worker', 'm': 'PROCESS', 'r': 'jobs export', 'ms': 2400.0, 'k': 'http'}"),
    (1, "{'s': 'worker', 'm': 'PROCESS', 'r': 'jobs usage-rollup', 'ms': 900.0, 'k': 'http'}"),
    (2, "{'s': 'api', 'm': 'SELECT', 'r': 'postgresql: SELECT app.reports', 'ms': 6.0, 'k': 'vendor'}"),
    (1, "{'s': 'api', 'm': 'POST', 'r': 'Stripe: create checkout session', 'ms': 420.0, 'k': 'vendor'}"),
    (1, "{'s': 'api', 'm': 'GET', 'r': 'Stripe: retrieve subscription', 'ms': 190.0, 'k': 'vendor'}"),
    (2, "{'s': 'worker', 'm': 'POST', 'r': 'Postmark: send email', 'ms': 310.0, 'k': 'vendor'}"),
    (1, "{'s': 'worker', 'm': 'PUT', 'r': 'S3: put object', 'ms': 240.0, 'k': 'vendor'}"),
];

const STATUS: &[(u32, &str)] = &[(965, "200"), (8, "201"), (5, "304"), (8, "404"), (4, "401"), (3, "400"), (1, "429"), (3, "500"), (2, "502"), (1, "503")];

const LOGMSG: &[(u32, &str)] = &[
    (26, "{'l': 'info', 'm': 'request completed', 's': 'api'}"),
    (16, "{'l': 'info', 'm': 'report rendered', 's': 'api'}"),
    (10, "{'l': 'info', 'm': 'session refreshed', 's': 'api'}"),
    (10, "{'l': 'info', 'm': 'page rendered', 's': 'web'}"),
    (8, "{'l': 'info', 'm': 'job finished: send-email', 's': 'worker'}"),
    (6, "{'l': 'info', 'm': 'job finished: export', 's': 'worker'}"),
    (5, "{'l': 'debug', 'm': 'cache miss for report definition', 's': 'api'}"),
    (6, "{'l': 'warn', 'm': 'slow query: report run took longer than 500 ms', 's': 'api'}"),
    (3, "{'l': 'warn', 'm': 'payment provider rate limit close to quota', 's': 'api'}"),
    (2, "{'l': 'warn', 'm': 'retrying email delivery', 's': 'worker'}"),
    (2, "{'l': 'error', 'm': 'upstream timeout calling the payment provider', 's': 'api'}"),
    (1, "{'l': 'error', 'm': 'database connection pool exhausted', 's': 'api'}"),
    (1, "{'l': 'error', 'm': 'export failed: object storage returned 503', 's': 'worker'}"),
];

/// Milliseconds into the (home) day: a steady base (the other side of the
/// world, bots of habit) under peaks in the late morning and mid afternoon.
const TOD: &str = "CAST(((CASE WHEN random() < 0.28 THEN random() * 24 WHEN random() < 0.58 THEN 15.0 + ((random() + random() + random()) / 3 - 0.5) * 9 ELSE 10.5 + ((random() + random() + random()) / 3 - 0.5) * 8 END + 24) % 24) * 3600000 AS BIGINT)";

/// Two knobs for capacity tests (docs/CAPACITY.md), read from the environment so the
/// ordinary `seed` command stays as it is:
/// `FEATHERSTAT_SEED_CARDINALITY=10` makes the vocabulary ten times as wide — 40,000
/// report pages instead of 4,000, 60,000 signed-in users instead of 6,000, each city split
/// into 100 districts, and a long tail of referring sites (3,000) — and
/// `FEATHERSTAT_SEED_SERVICES=0.2` scales the requests and logs that come with the events
/// (to spend a disk budget on events).
fn knob(name: &str, default: f64) -> f64 {
    std::env::var(name).ok().and_then(|v| v.parse::<f64>().ok()).filter(|v| *v > 0.0).unwrap_or(default)
}

pub fn run(app: &App, days: u32, events_per_day: u64, reset: bool) -> Result<()> {
    let wide = knob("FEATHERSTAT_SEED_CARDINALITY", 1.0);
    let services = knob("FEATHERSTAT_SEED_SERVICES", 1.0);
    let (reports, users) = ((4000.0 * wide) as i64, (6000.0 * wide) as i64);
    // (nothing extra at the default width: the same cities and referrers as ever)
    let (city_x, ref_x) = if wide > 1.0 {
        (format!("' ' || CAST(CAST(floor(pow(random(), 2) * {}) AS BIGINT) AS VARCHAR)", (10.0 * wide) as i64), format!("CASE WHEN random() < 0.12 THEN 'site-' || CAST(CAST(floor(pow(random(), 2) * {}) AS BIGINT) AS VARCHAR) || '.example.net' ELSE '' END", (300.0 * wide) as i64))
    } else {
        ("''".to_string(), "''".to_string())
    };
    let conn = app.db.connect()?;
    let now = now_ms();
    let off = app.off;
    let today0 = floor_to(now, DAY, off);
    if reset {
        tracing::info!("deleting existing data");
        for ds in DATASETS.iter().filter(|d| d.view_sql.is_none()) {
            conn.execute_batch(&format!("DELETE FROM {};", ds.name))?;
        }
    }
    let t0 = std::time::Instant::now();
    let per_session = 8.0;
    for d in (0..days as i64).rev() {
        let day0 = today0 - d * DAY;
        let day1 = (day0 + DAY).min(now);
        let dayn = day0 / DAY;
        let progress = 1.0 - d as f64 / days.max(1) as f64;
        let weekday = ((day0 + off) / DAY + 4).rem_euclid(7); // 0 = Sunday
        let mult = (0.65 + 0.7 * progress) * if weekday == 0 || weekday == 6 { 0.88 } else { 1.0 } * (0.93 + 0.14 * ((dayn * 7919 % 100) as f64 / 100.0));
        let sessions = ((events_per_day as f64 / per_session) * mult) as i64;
        let report = format!("CAST(floor(pow(random(), 3) * {reports}) AS BIGINT)");
        let blog = |r: &str| format!("('/blog/' || {BLOG}[1 + CAST(floor({r} * 12) AS BIGINT)])");
        let docs = |r: &str| format!("('/docs/' || {DOCS}[1 + CAST(floor({r} * 10) AS BIGINT)])");
        conn.execute_batch(&format!(
            "CREATE OR REPLACE TEMP TABLE seed_s AS
             SELECT i, {day0} + {TOD} AS start,
               CAST(hash({dayn}, CAST(i * 0.83 AS BIGINT)) >> 1 AS BIGINT) AS visitor,
               CAST(hash({dayn}, i, 's') >> 1 AS BIGINT) AS sid,
               CASE WHEN random() < 0.3 THEN 'u-' || lpad(CAST(CAST(floor(pow(random(), 1.6) * {users}) AS BIGINT) AS VARCHAR), 5, '0') ELSE '' END AS user_id,
               {geo} AS g, {src} AS s, {dev} AS dv, {city_x} AS cx, {ref_x} AS rx,
               {entry} AS entry, random() AS re,
               1 + CAST(floor(-ln(1 - random() * 0.999) * {mean}) AS BIGINT) AS n
             FROM range({sessions}) t(i);",
            geo = pick(GEO, "random()"),
            src = pick(SRC, "random()"),
            dev = pick(DEV, "random()"),
            entry = pick(ENTRY, "random()"),
            mean = per_session - 1.6,
        ))?;
        conn.execute_batch(&format!(
            "INSERT INTO events
             SELECT ts, '{SITE}', name, visitor, sid, user_id, dv.p, 'example.com',
               CASE WHEN k = 0 THEN (CASE entry WHEN 'B' THEN {blog_e} WHEN 'D' THEN {docs_e} ELSE entry END)
                    WHEN name IN ('report_viewed', 'export') THEN '/app/reports/' || rid
                    WHEN name = 'search' THEN '/app/search'
                    WHEN name = 'project_created' THEN '/app/projects'
                    WHEN name = 'invite_sent' THEN '/app/team'
                    WHEN name IN ('checkout_started', 'upgrade') THEN '/app/settings/billing'
                    WHEN name = 'signup' THEN '/signup'
                    WHEN name = 'login' THEN '/login'
                    WHEN name = 'download' THEN {docs_2}
                    WHEN name = 'outbound' THEN (CASE WHEN r3 < 0.5 THEN '/' ELSE {docs_2} END)
                    WHEN user_id <> '' THEN (CASE WHEN r2 < 0.3 THEN '/app/dashboard' WHEN r2 < 0.52 THEN '/app/reports/' || rid WHEN r2 < 0.66 THEN '/app/projects' WHEN r2 < 0.78 THEN '/app/reports' WHEN r2 < 0.86 THEN '/app/team' WHEN r2 < 0.94 THEN '/app/settings' ELSE '/app/settings/billing' END)
                    ELSE (CASE WHEN r2 < 0.3 THEN '/' WHEN r2 < 0.48 THEN '/pricing' WHEN r2 < 0.6 THEN '/features' WHEN r2 < 0.76 THEN {blog_3} WHEN r2 < 0.9 THEN {docs_3} WHEN r2 < 0.95 THEN '/signup' WHEN r2 < 0.98 THEN '/login' ELSE '/changelog' END) END,
               CASE WHEN rx <> '' THEN rx ELSE s.ref END, CASE WHEN rx <> '' THEN rx ELSE s.s END, CASE WHEN rx <> '' THEN 'referral' ELSE s.ch END,
               CASE WHEN rx <> '' THEN '' ELSE s.us END, CASE WHEN rx <> '' THEN '' ELSE s.um END, CASE WHEN rx <> '' THEN '' ELSE s.uc END,
               g.c, g.r, g.city || cx, dv.d, dv.b, dv.o, g.l, g.lat, g.lng,
               CASE WHEN name = 'report_viewed' THEN round(20 + pow(r2, 3) * 50000)
                    WHEN name = 'export' THEN round(10 + pow(r2, 2) * 20000)
                    WHEN name IN ('checkout_started', 'upgrade') THEN (CASE WHEN r2 < 0.6 THEN 29.0 WHEN r2 < 0.9 THEN 79.0 ELSE 199.0 END)
                    WHEN name = 'web_vital' THEN (CASE WHEN r3 < 0.4 THEN round(500 + pow(r2, 2) * 4000) WHEN r3 < 0.7 THEN round(pow(r2, 3) * 0.5, 4) ELSE round(40 + pow(r2, 2) * 500) END) END,
               CASE WHEN name = 'engage' THEN round(2000 + pow(r2, 2) * 90000) END,
               CASE WHEN name = 'engage' THEN round(20 + r2 * 80) END,
               CASE WHEN name = 'report_viewed' THEN CAST(json_object('reportId', rid, 'kind', ['table', 'chart', 'funnel', 'cohort', 'map'][1 + CAST(floor(r2 * 5) AS BIGINT)], 'source', ['dashboard', 'search', 'link', 'email', 'share'][1 + CAST(floor(r3 * 5) AS BIGINT)]) AS JSON)
                    WHEN name = 'search' THEN CAST(json_object('scope', ['all', 'reports', 'projects', 'people', 'docs'][1 + CAST(floor(r2 * 5) AS BIGINT)], 'results', CAST(floor(r3 * 240) AS BIGINT)) AS JSON)
                    WHEN name IN ('checkout_started', 'upgrade') THEN CAST(json_object('plan', CASE WHEN r2 < 0.6 THEN 'starter' WHEN r2 < 0.9 THEN 'team' ELSE 'business' END, 'interval', CASE WHEN r3 < 0.7 THEN 'monthly' ELSE 'yearly' END) AS JSON)
                    WHEN name IN ('signup', 'login') THEN CAST(json_object('method', ['email', 'google', 'github'][1 + CAST(floor(r2 * 3) AS BIGINT)]) AS JSON)
                    WHEN name = 'web_vital' THEN CAST(json_object('metric', CASE WHEN r3 < 0.4 THEN 'LCP' WHEN r3 < 0.7 THEN 'CLS' ELSE 'INP' END) AS JSON)
                    WHEN name = 'js_error' THEN CAST(json_object('message', ['TypeError: Cannot read properties of undefined', 'ResizeObserver loop limit exceeded', 'ChunkLoadError: Loading chunk 7 failed', 'NetworkError when attempting to fetch resource'][1 + CAST(floor(r2 * 4) AS BIGINT)], 'source', 'https://example.com/assets/app.js', 'line', CAST(floor(r3 * 900) AS BIGINT)) AS JSON)
                    WHEN name = 'outbound' THEN CAST(json_object('url', ['https://github.com/example/sdk', 'https://status.example.com/', 'https://x.com/example', 'https://www.youtube.com/watch'][1 + CAST(floor(r2 * 4) AS BIGINT)]) AS JSON)
                    WHEN name = 'download' THEN CAST(json_object('url', 'https://example.com/files/' || ['security-whitepaper.pdf', 'brand-kit.zip', 'sample-export.csv'][1 + CAST(floor(r2 * 3) AS BIGINT)]) AS JSON)
                    WHEN name = 'export' THEN CAST(json_object('format', ['csv', 'xlsx', 'pdf'][1 + CAST(floor(r3 * 3) AS BIGINT)]) AS JSON)
                    WHEN name = 'project_created' THEN CAST(json_object('template', ['blank', 'sales', 'marketing', 'support'][1 + CAST(floor(r2 * 4) AS BIGINT)]) AS JSON)
                    WHEN name = 'invite_sent' THEN CAST(json_object('role', ['member', 'admin', 'viewer'][1 + CAST(floor(r2 * 3) AS BIGINT)]) AS JSON) END,
               dv.p
             FROM (
               SELECT x.*, CASE WHEN k = 0 THEN 'pageview'
                                WHEN user_id = '' AND nm IN ('report_viewed', 'search', 'project_created', 'export', 'invite_sent', 'checkout_started', 'upgrade', 'signup', 'login') THEN 'pageview'
                                WHEN nm = 'signup' AND r3 > 0.4 THEN 'pageview'
                                ELSE nm END AS name
               FROM (
                 SELECT seed_s.*, k, start + k * 26000 + CAST(random() * 22000 AS BIGINT) AS ts, {name} AS nm, random() AS r2, random() AS r3, CAST({report} AS VARCHAR) AS rid
                 FROM seed_s, LATERAL (SELECT unnest(range(n)) AS k)
               ) x
             ) WHERE ts >= {day0} AND ts < {day1} ORDER BY {order};",
            order = if d > 0 { "name, ts" } else { "ts" },
            name = pick(NAME, "random()"),
            blog_e = blog("re"),
            docs_e = docs("re"),
            docs_2 = docs("r2"),
            blog_3 = blog("r3"),
            docs_3 = docs("r3"),
        ))?;
        conn.execute_batch(&format!(
            "INSERT INTO sessions BY NAME
             SELECT min(ts) AS ts, session_id, max(ts) AS end_ts, any_value(site) AS site, any_value(visitor_id) AS visitor_id, max(user_id) AS user_id,
               arg_min(path, ts) AS entry_path, coalesce(arg_max(path, ts) FILTER (WHERE name = 'pageview'), arg_min(path, ts)) AS exit_path,
               any_value(source) AS source, any_value(channel) AS channel, any_value(referrer_host) AS referrer_host,
               any_value(utm_source) AS utm_source, any_value(utm_medium) AS utm_medium, any_value(utm_campaign) AS utm_campaign,
               any_value(country) AS country, any_value(region) AS region, any_value(city) AS city,
               any_value(device) AS device, any_value(browser) AS browser, any_value(os) AS os, any_value(platform) AS platform, any_value(origin) AS origin,
               CAST(max(ts) - min(ts) AS DOUBLE) AS duration_ms,
               CAST(count(*) FILTER (WHERE name = 'pageview') AS DOUBLE) AS pageviews,
               CAST(count(*) FILTER (WHERE name <> 'engage') AS DOUBLE) AS events,
               CAST(count(*) FILTER (WHERE name = 'pageview') <= 1 AND count(*) FILTER (WHERE name NOT IN ('pageview', 'engage')) = 0 AS DOUBLE) AS bounce
             FROM events WHERE ts >= {day0} AND ts < {day1} GROUP BY session_id ORDER BY 1;"
        ))?;
        // services: requests with per-route latency, a few bad minutes a day, logs, host metrics, uptime probes
        let requests = (events_per_day as f64 * 1.3 * mult * services) as i64;
        let incident = day0 + ((dayn * 7 + 3) % 24) * HOUR + ((dayn * 13) % 50) * MIN;
        conn.execute_batch(&format!(
            "INSERT INTO requests
             SELECT ts, rt.s, rt.s || '-' || CAST(1 + CAST(floor(r1 * 2) AS BIGINT) AS VARCHAR), rt.k, rt.m, rt.r, st,
               CASE WHEN st < 300 THEN '2xx' WHEN st < 400 THEN '3xx' WHEN st < 500 THEN '4xx' ELSE '5xx' END,
               round(rt.ms * exp(((r2 + r3 + r4) / 3 - 0.5) * 3.2) * (CASE WHEN ts >= {incident} AND ts < {incident} + 480000 THEN 3.5 ELSE 1 END) * (CASE WHEN st >= 500 THEN 4 ELSE 1 END), 2),
               CAST(300 + r3 * 24000 AS DOUBLE), '{SITE}', rt.s
             FROM (
               SELECT ts, r1, r2, r3, r4, rt, CASE WHEN ts >= {incident} AND ts < {incident} + 480000 AND r1 < 0.12 THEN 503 ELSE st0 END AS st
               FROM (SELECT {day0} + {TOD} AS ts, random() AS r1, random() AS r2, random() AS r3, random() AS r4, {route} AS rt, {status} AS st0 FROM range({requests}))
             ) WHERE ts < {day1} ORDER BY {order};",
            order = if d > 0 { "rt.s, rt.k, rt.r, ts" } else { "ts" },
            route = pick(ROUTE, "random()"),
            status = pick(STATUS, "random()"),
        ))?;
        // traces of a share of those requests: the request itself, what it did inside, the
        // database, and for some a call into the worker (another service, same trace)
        conn.execute_batch(&format!(
            "INSERT INTO spans BY NAME
             SELECT CAST(floor(r.ts + r.duration_ms * st.a) AS BIGINT) AS ts, CAST(floor(((r.duration_ms * st.a) % 1) * 1000) AS DOUBLE) AS us,
               CASE WHEN st.s = '' THEN r.service ELSE st.s END AS service, CASE WHEN st.s = '' THEN r.host ELSE st.s || '-1' END AS host,
               CASE WHEN st.i = 0 THEN r.method || ' ' || r.route ELSE st.n END AS name, st.k AS kind,
               CASE WHEN r.status >= 500 AND st.i IN (0, 3) THEN 'error' ELSE 'ok' END AS status,
               CASE WHEN st.i = 0 THEN 'root' WHEN st.k = 'server' THEN 'service' ELSE '' END AS entry,
               round(r.duration_ms * st.d, 3) AS duration_ms, md5(r.t) AS trace_id, substr(md5(r.t || st.i), 1, 16) AS span_id,
               CASE WHEN st.i = 0 THEN '' ELSE substr(md5(r.t || st.p), 1, 16) END AS parent_id,
               CASE WHEN r.status >= 500 AND st.i = 3 THEN 'connection pool exhausted' ELSE '' END AS message,
               CASE st.i WHEN 0 THEN CAST(json_object('http', json_object('request', json_object('method', r.method), 'response', json_object('status_code', CAST(r.status AS INTEGER)), 'route', r.route)) AS JSON)
                 WHEN 3 THEN CAST(json_object('db', json_object('system', json_object('name', 'postgresql'), 'query', json_object('text', 'SELECT id, name FROM reports WHERE project_id = $1 LIMIT 50'))) AS JSON) END AS attrs,
               r.site, CASE WHEN st.s = '' THEN r.origin ELSE st.s END AS origin
             FROM (SELECT *, CAST(random() AS VARCHAR) || rowid AS t, random() < 0.3 AS far FROM requests WHERE ts >= {day0} AND ts < {day1} AND kind = 'http' AND random() < 0.12) r,
               (SELECT unnest([
                  {{'i': 0, 'p': 0, 's': '', 'n': '', 'k': 'server', 'a': 0.0, 'd': 1.0, 'far': false}},
                  {{'i': 1, 'p': 0, 's': '', 'n': 'check session', 'k': 'internal', 'a': 0.02, 'd': 0.09, 'far': false}},
                  {{'i': 2, 'p': 0, 's': '', 'n': 'load data', 'k': 'internal', 'a': 0.13, 'd': 0.45, 'far': false}},
                  {{'i': 3, 'p': 2, 's': '', 'n': 'SELECT app.reports', 'k': 'client', 'a': 0.15, 'd': 0.38, 'far': false}},
                  {{'i': 4, 'p': 0, 's': '', 'n': 'POST worker', 'k': 'client', 'a': 0.6, 'd': 0.25, 'far': true}},
                  {{'i': 5, 'p': 4, 's': 'worker', 'n': 'POST /jobs', 'k': 'server', 'a': 0.63, 'd': 0.2, 'far': true}},
                  {{'i': 6, 'p': 0, 's': '', 'n': 'render response', 'k': 'internal', 'a': 0.87, 'd': 0.11, 'far': false}}]) AS st)
             WHERE r.far OR NOT st.far ORDER BY {order};",
            order = if d > 0 { "trace_id, ts" } else { "ts" },
        ))?;
        let logs = (events_per_day as f64 * 0.18 * mult * services) as i64;
        conn.execute_batch(&format!(
            "INSERT INTO logs
             SELECT ts, lm.s, lm.s || '-' || CAST(1 + CAST(floor(r1 * 2) AS BIGINT) AS VARCHAR), lm.l, lm.m || ' (' || CAST(CAST(r1 * 1000000 AS BIGINT) AS VARCHAR) || ')',
               CASE WHEN lm.l = 'error' THEN CAST(json_object('ref', upper(substr(md5(CAST(r1 AS VARCHAR)), 1, 6)), 'route', '/api/v1/reports/:id/run') AS JSON) END, '{SITE}', lm.s
             FROM (SELECT {day0} + {TOD} AS ts, random() AS r1, {msg} AS lm FROM range({logs})) WHERE ts < {day1} ORDER BY {order};",
            order = if d > 0 { "lm.s, lm.l, ts" } else { "ts" },
            msg = pick(LOGMSG, "random()"),
        ))?;
        conn.execute_batch(&format!(
            "INSERT INTO metrics
             SELECT ts, m.n, h, CASE m.n WHEN 'db.pool.active' THEN 'api' WHEN 'queue.depth' THEN 'worker' ELSE '' END,
               round(greatest(0, m.base + m.amp * sin((ts % 86400000) / 86400000.0 * 6.28318 + hi) + m.amp * 0.35 * sin(ts / 600000.0 + hi * 2) + m.noise * (random() - 0.5)), 3), NULL, '{SITE}', 'hosts'
             FROM (SELECT {day0} + i * 10000 AS ts FROM range(8640) t(i)),
                  (SELECT unnest(['web-1', 'api-1', 'api-2', 'worker-1']) AS h, unnest([0.0, 1.3, 2.9, 4.1]) AS hi),
                  (SELECT unnest([
                     {{'n': 'system.cpu.user', 'base': 28.0, 'amp': 16.0, 'noise': 9.0}},
                     {{'n': 'system.load.5', 'base': 1.0, 'amp': 0.5, 'noise': 0.2}},
                     {{'n': 'system.mem.used_pct', 'base': 61.0, 'amp': 7.0, 'noise': 1.5}},
                     {{'n': 'system.load.1', 'base': 1.1, 'amp': 0.7, 'noise': 0.5}},
                     {{'n': 'system.disk.used_pct', 'base': 43.0, 'amp': 0.4, 'noise': 0.05}},
                     {{'n': 'system.net.rx_bytes', 'base': 420000.0, 'amp': 260000.0, 'noise': 90000.0}},
                     {{'n': 'system.net.tx_bytes', 'base': 980000.0, 'amp': 610000.0, 'noise': 200000.0}},
                     {{'n': 'queue.depth', 'base': 14.0, 'amp': 9.0, 'noise': 8.0}},
                     {{'n': 'db.pool.active', 'base': 6.0, 'amp': 4.0, 'noise': 3.0}}
                   ]) AS m)
             WHERE ts < {day1} ORDER BY {order};",
            order = if d > 0 { "m.n, h, ts" } else { "ts" },
        ))?;
        conn.execute_batch(&format!(
            "INSERT INTO checks
             SELECT ts, mon.n, mon.u, CAST(ok AS DOUBLE), CASE WHEN ok THEN 200.0 ELSE 503.0 END, round(mon.ms * (0.7 + random() * 0.9) * (CASE WHEN ok THEN 1 ELSE 6 END), 1), CASE WHEN ok THEN '' ELSE 'status 503, expected 200' END, '{SITE}'
             FROM (SELECT ts, mon, NOT (ts >= {incident} AND ts < {incident} + 480000 AND mon.n = 'API') AND random() > 0.0006 AS ok
                   FROM (SELECT {day0} + i * 30000 AS ts FROM range(2880) t(i)),
                        (SELECT unnest([{{'n': 'API', 'u': 'https://api.example.com/health', 'ms': 48.0}}, {{'n': 'Website', 'u': 'https://example.com/', 'ms': 120.0}}]) AS mon))
             WHERE ts < {day1} ORDER BY ts;"
        ))?;
        tracing::info!("seeded day {}/{} ({} sessions, {:.0}s elapsed)", days as i64 - d, days, sessions, t0.elapsed().as_secs_f64());
    }
    // the demo project and its sources (web, ios, api …) go on record like any sender's
    for (i, ds) in DATASETS.iter().enumerate().filter(|(_, d)| d.view_sql.is_none()) {
        let origin = if ds.field("origin").is_some() { "origin" } else { "''" };
        for r in &crate::db::run(&conn, &format!("SELECT DISTINCT site, {origin} FROM {} WHERE coalesce(site, '') <> ''", ds.name))?.rows {
            app.projects.observe(&r[0].key(), &r[1].key(), i);
        }
    }
    conn.execute_batch("DROP TABLE IF EXISTS seed_s; CHECKPOINT;")?;
    // the dashboard built on this vocabulary (the generic built-ins are installed by `serve`)
    crate::defaults::install_demo(app)?;
    let n = crate::db::scalar_i64(&conn, "SELECT count(*) FROM events")?;
    tracing::info!("seed done: {n} events in {:.0}s; rebuilding rollups next", t0.elapsed().as_secs_f64());
    Ok(())
}
