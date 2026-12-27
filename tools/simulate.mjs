#!/usr/bin/env node
// Live traffic simulator for Featherstat: believable activity of an example
// product (a small SaaS web app with visitors worldwide) so the dashboards are
// alive. Node 22, zero dependencies.
//
//   node tools/simulate.mjs --url http://localhost:7700 --eps 15
//   node tools/simulate.mjs --backfill 6h --seed 7 --duration 600
//
// Posts to /api/ingest/{events,requests,logs,metrics} (docs/API.md §9), one
// batch per dataset per second, and adds the "Demo" dashboard
// (src/demo_dashboard.json) if the server does not have it. See `--help`.

import { parseArgs } from 'node:util';
import { readFile } from 'node:fs/promises';

// ───────────────────────────── options ─────────────────────────────

const HELP = `Featherstat traffic simulator: an example SaaS product

  --url <base>        Featherstat base URL            (default http://localhost:7700)
  --token <token>     ingest bearer token              (default $FEATHERSTAT_INGEST_TOKEN, else none)
  --eps <n>           average events/second over a day, rows of the events dataset (default 15)
  --duration <sec>    stop after this many seconds of live traffic (default: until Ctrl-C)
  --backfill <span>   first generate this much history ending now: 90s, 30m, 6h, 2d
  --seed <n>          deterministic run (same seed, same people and choices)
  --site <name>       site on every event              (default demo)
  --no-dashboard      do not add the "Demo" dashboard to the server
  --help
`;

const { values: argv } = parseArgs({
  options: {
    url: { type: 'string', default: 'http://localhost:7700' },
    token: { type: 'string' },
    eps: { type: 'string', default: '15' },
    duration: { type: 'string' },
    backfill: { type: 'string' },
    seed: { type: 'string' },
    site: { type: 'string', default: 'demo' },
    'no-dashboard': { type: 'boolean', default: false },
    help: { type: 'boolean', default: false },
  },
});
if (argv.help) { process.stdout.write(HELP); process.exit(0); }

function fail(msg) { process.stderr.write(`simulate: ${msg}\n\n${HELP}`); process.exit(2); }
function parseSpan(s) {
  const m = /^(\d+(?:\.\d+)?)(s|m|h|d)?$/.exec(String(s).trim());
  if (!m) fail(`cannot read the time span "${s}" (use 90s, 30m, 6h, 2d)`);
  return Number(m[1]) * { s: 1e3, m: 6e4, h: 36e5, d: 864e5 }[m[2] || 's'];
}

const BASE = argv.url.replace(/\/+$/, '');
const TOKEN = argv.token ?? process.env.FEATHERSTAT_INGEST_TOKEN ?? '';
const EPS = Number(argv.eps);
const SITE = argv.site;
const SEED = argv.seed === undefined ? (Date.now() ^ (process.pid << 8)) >>> 0 : Number(argv.seed) >>> 0;
const DURATION_MS = argv.duration === undefined ? Infinity : Number(argv.duration) * 1000;
const BACKFILL_MS = argv.backfill === undefined ? 0 : parseSpan(argv.backfill);
if (!(EPS > 0)) fail('--eps must be a number above 0');
if (argv.seed !== undefined && !Number.isFinite(Number(argv.seed))) fail('--seed must be a number');
if (Number.isNaN(DURATION_MS) || DURATION_MS < 0) fail('--duration is a number of seconds');
try { new URL(BASE); } catch { fail(`--url "${argv.url}" is not a URL`); }

// ───────────────────────────── randomness ─────────────────────────────

/** mulberry32: small, fast, deterministic for a seed. */
function rng(seed) {
  let s = seed >>> 0;
  return () => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = Math.imul(s ^ (s >>> 15), s | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

class Rand {
  constructor(seed) { this.r = rng(seed); }
  f() { return this.r(); }
  chance(p) { return this.r() < p; }
  int(lo, hi) { return lo + Math.floor(this.r() * (hi - lo + 1)); }
  between(lo, hi) { return lo + this.r() * (hi - lo); }
  pick(xs) { return xs[Math.floor(this.r() * xs.length)]; }
  /** `xs` of [item, weight] pairs. */
  weighted(xs) {
    let total = 0;
    for (const x of xs) total += x[1];
    let roll = this.r() * total;
    for (const x of xs) { roll -= x[1]; if (roll < 0) return x[0]; }
    return xs[xs.length - 1][0];
  }
  normal() { return Math.sqrt(-2 * Math.log(1 - this.r())) * Math.cos(2 * Math.PI * this.r()); }
  /** Log-normal with the given median; sigma is the spread of the log. */
  lognormal(median, sigma) { return median * Math.exp(sigma * this.normal()); }
  exp(mean) { return -Math.log(1 - this.r()) * mean; }
  poisson(lambda) {
    if (lambda <= 0) return 0;
    if (lambda > 40) return Math.max(0, Math.round(lambda + Math.sqrt(lambda) * this.normal()));
    const limit = Math.exp(-lambda);
    let k = 0, p = 1;
    do { k++; p *= this.r(); } while (p > limit);
    return k - 1;
  }
  hex(n) { let s = ''; while (s.length < n) s += Math.floor(this.r() * 16).toString(16); return s; }
  id36(n) { let s = ''; while (s.length < n) s += Math.floor(this.r() * 36).toString(36); return s; }
}

// ───────────────────────────── the world ─────────────────────────────

// The example product: a small SaaS web app. Marketing pages, a blog and docs
// on example.com; behind the login an app with projects, reports, a team page
// and billing. Three services (web, api, worker) and a database; the api calls
// a payment provider, the worker an email provider and object storage.
// `featherstat seed` (src/seed.rs) writes the same vocabulary in bulk.

// Where visitors are: [city, region, country, lat, lng, weight, hours east of UTC, language].
const HOMES = [
  ['San Francisco', 'California', 'US', 37.7749, -122.4194, 8, -8, 'en-US'],
  ['New York', 'New York', 'US', 40.7128, -74.006, 7, -5, 'en-US'],
  ['Austin', 'Texas', 'US', 30.2672, -97.7431, 4, -6, 'en-US'],
  ['Seattle', 'Washington', 'US', 47.6062, -122.3321, 3, -8, 'en-US'],
  ['Chicago', 'Illinois', 'US', 41.8781, -87.6298, 3, -6, 'en-US'],
  ['Boston', 'Massachusetts', 'US', 42.3601, -71.0589, 2, -5, 'en-US'],
  ['Toronto', 'Ontario', 'CA', 43.6532, -79.3832, 4, -5, 'en-CA'],
  ['Vancouver', 'British Columbia', 'CA', 49.2827, -123.1207, 2, -8, 'en-CA'],
  ['Mexico City', 'Mexico City', 'MX', 19.4326, -99.1332, 2, -6, 'es-MX'],
  ['São Paulo', 'São Paulo', 'BR', -23.5505, -46.6333, 4, -3, 'pt-BR'],
  ['Buenos Aires', 'Buenos Aires', 'AR', -34.6037, -58.3816, 1, -3, 'es-AR'],
  ['London', 'England', 'GB', 51.5072, -0.1276, 7, 0, 'en-GB'],
  ['Manchester', 'England', 'GB', 53.4808, -2.2426, 2, 0, 'en-GB'],
  ['Dublin', 'Leinster', 'IE', 53.3498, -6.2603, 1, 0, 'en-IE'],
  ['Berlin', 'Berlin', 'DE', 52.52, 13.405, 6, 1, 'de-DE'],
  ['Munich', 'Bavaria', 'DE', 48.1351, 11.582, 3, 1, 'de-DE'],
  ['Paris', 'Île-de-France', 'FR', 48.8566, 2.3522, 5, 1, 'fr-FR'],
  ['Amsterdam', 'North Holland', 'NL', 52.3676, 4.9041, 4, 1, 'nl-NL'],
  ['Madrid', 'Madrid', 'ES', 40.4168, -3.7038, 3, 1, 'es-ES'],
  ['Milan', 'Lombardy', 'IT', 45.4642, 9.19, 2, 1, 'it-IT'],
  ['Stockholm', 'Stockholm', 'SE', 59.3293, 18.0686, 2, 1, 'sv-SE'],
  ['Warsaw', 'Mazovia', 'PL', 52.2297, 21.0122, 2, 1, 'pl-PL'],
  ['Istanbul', 'Istanbul', 'TR', 41.0082, 28.9784, 1, 3, 'tr-TR'],
  ['Lagos', 'Lagos', 'NG', 6.5244, 3.3792, 1, 1, 'en-NG'],
  ['Johannesburg', 'Gauteng', 'ZA', -26.2041, 28.0473, 1, 2, 'en-ZA'],
  ['Dubai', 'Dubai', 'AE', 25.2048, 55.2708, 1, 4, 'en-AE'],
  ['Bengaluru', 'Karnataka', 'IN', 12.9716, 77.5946, 5, 5.5, 'en-IN'],
  ['Mumbai', 'Maharashtra', 'IN', 19.076, 72.8777, 3, 5.5, 'en-IN'],
  ['Singapore', 'Singapore', 'SG', 1.3521, 103.8198, 2, 8, 'en-SG'],
  ['Seoul', 'Seoul', 'KR', 37.5665, 126.978, 2, 9, 'ko-KR'],
  ['Tokyo', 'Tokyo', 'JP', 35.6762, 139.6503, 3, 9, 'ja-JP'],
  ['Sydney', 'New South Wales', 'AU', -33.8688, 151.2093, 3, 10, 'en-AU'],
].map(([city, region, country, lat, lng, w, tz, lang]) => ({ city, region, country, lat, lng, w, tz, lang }));

const BLOG = ['how-we-cut-query-time', 'launch-week', 'dashboards-that-get-read', 'pricing-update', 'soc2-report', 'funnels-explained',
  'year-in-review', 'customer-story-northwind', 'retention-cohorts', 'what-is-a-session', 'new-export-formats', 'dark-mode'];
const DOCS = ['getting-started', 'install', 'api', 'projects', 'reports', 'sharing', 'billing', 'sso', 'webhooks', 'exports'];
const REPORT_KINDS = [['table', 34], ['chart', 30], ['funnel', 16], ['cohort', 10], ['map', 10]];
const PLANS = { starter: 29, team: 79, business: 199 };
const OUTBOUND = ['https://github.com/example/sdk', 'https://status.example.com/', 'https://x.com/example', 'https://www.youtube.com/watch'];
const DOWNLOADS = ['security-whitepaper.pdf', 'brand-kit.zip', 'sample-export.csv'];
const JS_ERRORS = ['TypeError: Cannot read properties of undefined (reading \'id\')', 'ResizeObserver loop limit exceeded',
  'ChunkLoadError: Loading chunk 7 failed', 'NetworkError when attempting to fetch resource'];

// How busy an hour of the local day is: people use a work tool at work.
const LOCAL = [0.12, 0.08, 0.06, 0.05, 0.06, 0.1, 0.25, 0.55, 1.0, 1.45, 1.7, 1.75,
  1.45, 1.55, 1.75, 1.7, 1.5, 1.2, 0.9, 0.75, 0.7, 0.6, 0.4, 0.22];
const curve = (h) => { const i = Math.floor(h), f = h - i; return LOCAL[i] * (1 - f) + LOCAL[(i + 1) % 24] * f; };
const hourAt = (ts, tz) => ((((ts / 36e5 + tz) % 24) + 24) % 24);
const HOME_W = HOMES.reduce((a, h) => a + h.w, 0);
// The whole world's activity at a moment, normalised to a mean of 1 over a day so --eps is the daily average.
const WORLD_MEAN = LOCAL.reduce((a, b) => a + b, 0) / 24;
let diurnalAt = -1, diurnalIs = 1;
function diurnal(ts) {
  const minute = Math.floor(ts / 60_000);
  if (minute !== diurnalAt) {
    let a = 0;
    for (const h of HOMES) a += h.w * curve(hourAt(ts, h.tz));
    diurnalAt = minute; diurnalIs = a / HOME_W / WORLD_MEAN;
  }
  return diurnalIs;
}
const utcDay = (ts) => new Date(ts).toISOString().slice(0, 10).replace(/-/g, '');

// Traffic sources: [key, weight, how a session of that source looks].
const SOURCES = [
  ['google', 30, { referrer: 'https://www.google.com/' }],
  ['direct', 28, {}],
  ['x', 5, { referrer: 'https://t.co/' }],
  ['linkedin', 5, { referrer: 'https://www.linkedin.com/' }],
  ['github', 4, { referrer: 'https://github.com/' }],
  ['hn', 4, { referrer: 'https://news.ycombinator.com/', blog: true }],
  ['reddit', 3, { referrer: 'https://www.reddit.com/', blog: true }],
  ['youtube', 3, { referrer: 'https://www.youtube.com/' }],
  ['bing', 2, { referrer: 'https://www.bing.com/' }],
  ['duckduckgo', 2, { referrer: 'https://duckduckgo.com/' }],
  ['referral', 2, { referrers: ['https://www.producthunt.com/', 'https://chatgpt.com/', 'https://dev.to/', 'https://stackoverflow.com/'] }],
  ['campaign_google', 5, { referrer: 'https://www.google.com/', utm_source: 'google', utm_medium: 'cpc', utm_campaign: 'brand-search', pricing: true }],
  ['campaign_linkedin', 3, { referrer: 'https://www.linkedin.com/', utm_source: 'linkedin', utm_medium: 'paid_social', utm_campaign: 'spring-launch', pricing: true }],
  ['email', 4, { utm_source: 'newsletter', utm_medium: 'email', utm_campaign: 'product-updates', blog: true }],
];

const HOSTS = [
  { host: 'web-1', service: 'web' },
  { host: 'web-2', service: 'web' },
  { host: 'api-1', service: 'api' },
  { host: 'api-2', service: 'api' },
  { host: 'worker-1', service: 'worker' },
  { host: 'db-1', service: 'postgres' },
];
const hostsOf = (service) => HOSTS.filter((h) => h.service === service).map((h) => h.host);

// What each service answers, with the route as its router names it:
// [service, median ms, sigma, median bytes, group]. The worker's "requests" are
// the jobs it processes (the way OpenTelemetry consumer spans arrive).
const ROUTES = {
  'GET /': ['web', 14, 0.4, 24000, 'page'],
  'GET /pricing': ['web', 12, 0.4, 19000, 'page'],
  'GET /features': ['web', 12, 0.4, 21000, 'page'],
  'GET /about': ['web', 11, 0.4, 12000, 'page'],
  'GET /changelog': ['web', 16, 0.4, 30000, 'page'],
  'GET /signup': ['web', 9, 0.4, 8000, 'page'],
  'GET /login': ['web', 9, 0.4, 7000, 'page'],
  'GET /blog/:slug': ['web', 22, 0.45, 38000, 'page'],
  'GET /docs/:page': ['web', 18, 0.45, 33000, 'page'],
  'GET /app/*': ['web', 9, 0.4, 5200, 'page'],
  'GET /api/v1/me': ['api', 9, 0.4, 640, 'auth'],
  'GET /api/v1/projects': ['api', 28, 0.5, 5200, 'read'],
  'GET /api/v1/projects/:id': ['api', 24, 0.5, 3100, 'read'],
  'POST /api/v1/projects': ['api', 70, 0.45, 700, 'write'],
  'GET /api/v1/reports': ['api', 32, 0.5, 8800, 'read'],
  'GET /api/v1/reports/:id': ['api', 36, 0.5, 4200, 'report'],
  'POST /api/v1/reports/:id/run': ['api', 180, 0.6, 46000, 'report'],
  'GET /api/v1/search': ['api', 85, 0.55, 6400, 'report'],
  'GET /api/v1/team': ['api', 21, 0.5, 2400, 'read'],
  'POST /api/v1/invites': ['api', 48, 0.45, 300, 'write'],
  'POST /api/v1/exports': ['api', 55, 0.45, 180, 'write'],
  'GET /api/v1/dashboard': ['api', 52, 0.5, 9600, 'read'],
  'GET /api/v1/billing/subscription': ['api', 41, 0.5, 900, 'billing'],
  'POST /api/v1/billing/checkout': ['api', 320, 0.4, 420, 'billing'],
  'POST /webhooks/stripe': ['api', 30, 0.5, 40, 'billing'],
  'POST /api/v1/auth/signup': ['api', 260, 0.35, 1100, 'auth'],
  'POST /api/v1/auth/login': ['api', 210, 0.35, 1100, 'auth'],
  'POST /api/v1/auth/logout': ['api', 12, 0.4, 20, 'auth'],
  'PROCESS jobs send-email': ['worker', 340, 0.4, 0, 'job'],
  'PROCESS jobs export': ['worker', 2400, 0.6, 0, 'job'],
  'PROCESS jobs usage-rollup': ['worker', 900, 0.4, 0, 'job'],
};
// Calls a service makes, named "<what was called>: <operation>" as OpenTelemetry
// client spans arrive: [calling service, method, median ms, sigma].
const VENDORS = {
  'postgresql: SELECT app.reports': ['api', 'SELECT', 6, 0.6],
  'postgresql: SELECT app.events': ['api', 'SELECT', 95, 0.7],
  'postgresql: INSERT app.usage_daily': ['worker', 'INSERT', 40, 0.5],
  'Stripe: create checkout session': ['api', 'POST', 420, 0.4],
  'Stripe: retrieve subscription': ['api', 'GET', 190, 0.45],
  'Postmark: send email': ['worker', 'POST', 310, 0.4],
  'S3: put object': ['worker', 'PUT', 240, 0.5],
};

// Share of visits made by people who have an account, and how often such a
// person comes back on average (sets the size of the member pool).
const MEMBER_SHARE = 0.34;
const MEMBER_VISIT_EVERY_DAYS = 1.6;

const REF_ALPHABET = '23456789ABCDEFGHJKMNPQRSTUVWXYZ';

class World {
  constructor(seed, site, members = 0) {
    this.site = site;
    this.rand = new Rand(seed);
    this.ops = new Rand(seed ^ 0x51ed270b);   // incidents, metrics, background chatter
    this.spanRand = new Rand(seed ^ 0x7ace);  // traces: the other rows are the same without them
    this.sessions = 0;
    this.people = [];      // anonymous, recent; bounded
    this.members = [];     // signed-up accounts; bounded
    this.incidents = [];   // {from, to, kind}
    this.incidentCursor = 0;
    this.metrics = null;
    this.lastTick = 0;
    this.queue = 0;        // jobs waiting for the worker
    this.out = null;       // (dataset, row) => void, set by the caller
    this.reports = this.makeReports(600);
    this.seedMembers(members);
  }

  /** The reports people open, from a FIXED seed: the same ids every run. */
  makeReports(n) {
    const r = new Rand(0x53414153);   // "SAAS"
    return Array.from({ length: n }, (_, i) => ({
      id: r.id36(8), kind: r.weighted(REPORT_KINDS), rows: Math.round(r.lognormal(900, 1.3)) + 20,
      // Zipf-like popularity: a few reports take most of the views.
      w: 1 / Math.pow(i + 1, 0.85),
    }));
  }
  report() {
    const rs = this.reports;
    if (!this.reportTotal) this.reportTotal = rs.reduce((a, x) => a + x.w, 0);
    let roll = this.rand.f() * this.reportTotal;
    for (let i = 0; i < rs.length; i++) { roll -= rs[i].w; if (roll < 0) return rs[i]; }
    return rs[0];
  }

  // ── people ──
  /** The accounts that already exist. Drawn from a FIXED seed, whatever --seed
    * is, so the same user_ids come back run after run and retention has data. */
  seedMembers(n) {
    const r = new Rand(0x44454d4f);   // "DEMO"
    const noon = Date.UTC(2026, 0, 1, 14);
    for (let i = 0; i < n; i++) {
      const p = this.newPerson(noon, r);
      p.user = `u-${r.hex(20)}`;
      p.plan = r.weighted([[null, 62], ['starter', 22], ['team', 12], ['business', 4]]);
      p.projects = r.int(1, 6);
      this.members.push(p);
    }
    this.memberCap = Math.max(2000, Math.round(n * 1.3));
  }
  newPerson(ts, r = this.rand) {
    // Whoever is awake and at work is who turns up.
    const home = r.weighted(HOMES.map((x) => [x, x.w * curve(hourAt(ts, x.tz))]));
    const device = r.weighted([['desktop', 72], ['mobile', 25], ['tablet', 3]]);
    let os, browser;
    if (device === 'desktop') {
      [os, browser] = r.weighted([[['Windows', 'Chrome'], 30], [['macOS', 'Chrome'], 17], [['macOS', 'Safari'], 9], [['Windows', 'Edge'], 6],
        [['Windows', 'Firefox'], 5], [['Linux', 'Firefox'], 3], [['Linux', 'Chrome'], 2], [['macOS', 'Firefox'], 2]]);
    } else if (r.chance(['US', 'CA', 'GB', 'AU', 'JP', 'SE'].includes(home.country) ? 0.62 : 0.3)) {
      os = 'iOS'; browser = r.weighted([['Safari', 86], ['Chrome', 14]]);
    } else {
      os = 'Android'; browser = r.weighted([['Chrome', 84], ['Samsung Internet', 10], ['Firefox', 6]]);
    }
    const lang = r.chance(0.78) ? home.lang : 'en-US';
    return { key: r.hex(12), home, device, browser, os, lang, user: null, plan: null, projects: 0, visits: 0 };
  }
  /** Who is arriving: a member coming back, an anonymous visitor coming back, or someone new. */
  arrival(ts) {
    const r = this.rand;
    // Members come back unevenly: a few are here daily, most once in a while.
    if (this.members.length > 20 && r.chance(MEMBER_SHARE)) return this.members[Math.floor(this.members.length * r.f() ** 1.8)];
    if (this.people.length > 50 && r.chance(0.3)) return r.pick(this.people);
    const p = this.newPerson(ts);
    if (this.people.length < 40_000) this.people.push(p);
    else this.people[r.int(0, this.people.length - 1)] = p;
    return p;
  }
  join(p) {
    if (p.user) return;
    p.user = `u-${this.rand.hex(20)}`;
    if (this.members.length < this.memberCap) this.members.push(p);
    else this.members[this.rand.int(0, this.members.length - 1)] = p;
  }

  // ── incidents: short bursts of 5xx and slow answers ──
  incidentAt(ts) {
    const o = this.ops;
    if (!this.incidentCursor) this.incidentCursor = ts + o.exp(25 * 6e4);
    while (this.incidentCursor < ts + 36e5) {
      const from = this.incidentCursor, len = o.between(20e3, 110e3);
      this.incidents.push({ from, to: from + len, kind: o.weighted([['db', 5], ['reports', 3], ['vendor', 3]]), host: o.pick(hostsOf('api')) });
      this.incidentCursor = from + len + o.exp(45 * 6e4);
    }
    while (this.incidents.length && this.incidents[0].to < ts - 36e5) this.incidents.shift();
    for (const i of this.incidents) if (ts >= i.from && ts < i.to) return i;
    return null;
  }

  // ── rows ──
  request(ts, key, actor) {
    const r = this.rand, [service, median, sigma, bytes, group] = ROUTES[key];
    const sp = key.indexOf(' '), method = key.slice(0, sp), route = key.slice(sp + 1);
    const host = r.pick(hostsOf(service)), inc = this.incidentAt(ts);
    // The database going away hurts everything behind the api; slow report queries only the reports.
    const hit = inc && service !== 'web' && (inc.kind === 'db' ? group !== 'auth' || r.chance(0.5) : inc.kind === 'reports' && group === 'report');
    let ms = r.lognormal(median, sigma) * (0.85 + 0.3 * diurnal(ts));
    let status = method === 'POST' && /(projects|invites|exports|signup)$/.test(route) ? 201 : 200;
    const roll = r.f();
    if (hit && r.chance(inc.host === host ? 0.55 : 0.3)) {
      status = r.weighted([[500, 5], [503, 4], [504, 2]]);
      ms = status === 504 ? r.between(28_000, 30_500) : ms * r.between(3, 9);
    } else if (roll < 0.004) {
      status = r.weighted([[500, 6], [502, 2], [503, 2]]);
      ms *= r.between(1.5, 6);
    } else if (roll < 0.012 && (group === 'report' || group === 'page')) status = 404;
    else if (roll < 0.02 && (group === 'write' || group === 'auth') && !actor) status = 401;
    else if (roll < 0.014 && service === 'api') status = r.weighted([[400, 5], [429, 2], [409, 1]]);
    else if (hit) ms *= r.between(1.5, 4);
    else if (r.chance(0.012)) ms *= r.between(4, 12);   // a GC pause, a cold cache
    ms = Math.max(1, Math.round(ms * 10) / 10);
    const ok = status < 400;
    const size = !bytes ? 0 : ok ? Math.max(20, Math.round(r.lognormal(bytes, 0.35))) : r.int(60, 160);
    // Some requests arrive as an OpenTelemetry trace instead; the server makes the request row from it.
    const traced = this.traced(key) ? this.trace(ts, { service, host, method, route, status, ms, size }) : null;
    if (!traced) this.out('requests', { ts: Math.round(ts), service, host, kind: 'http', method, route, status, duration_ms: ms, bytes: size });
    const done = ts + ms;
    if (status >= 500) {
      const ref = this.ref();
      this.out('logs', {
        ts: Math.round(done), service, host, level: 'error',
        message: group === 'job' ? `job ${route.slice(5)} failed; ref ${ref}` : `${method} ${route} failed; ref ${ref}`,
        attrs: { route, method, status, ref, duration_ms: ms, ...traced,
          error: status === 504 ? 'TimeoutError: database query timed out after 30 seconds'
            : hit && inc.kind === 'db' ? 'ConnectionError: server closed the connection unexpectedly'
              : r.pick(['PoolTimeout: no connection available (20 in use, 9 waiting)', 'ECONNRESET: connection reset by peer', 'ValidationError: missing required field', 'TypeError: cannot read properties of null']) },
      });
    } else if (ms > 1500 && group !== 'job') {
      this.out('logs', { ts: Math.round(done), service, host, level: 'warn', message: `slow request: ${method} ${route} took ${Math.round(ms)} ms`, attrs: { route, duration_ms: ms } });
    } else if (r.chance(service === 'web' ? 0.06 : 0.03)) {
      // An access-log line per request; a sample of it.
      this.out('logs', { ts: Math.round(done), service, host, level: 'info', message: group === 'job' ? `job finished: ${route.slice(5)} in ${Math.round(ms)} ms` : `${method} ${route.replace(/:\w+/, r.id36(8))} ${status} ${Math.round(ms)}ms`, attrs: { status, duration_ms: ms } });
    }
    return { ok, status, ms, host };
  }

  /** One request in five of the api and the web server. (Over OpenTelemetry only the key says which project it is.) */
  traced(key) { return TOKEN && ['api', 'web'].includes(ROUTES[key][0]) && this.spanRand.chance(0.2); }

  /** The request as spans: checking the caller, a query or two, making the answer. */
  trace(ts, { service, host, method, route, status, ms, size }) {
    const r = this.spanRand, hex = (n) => Array.from({ length: n }, () => r.int(0, 15).toString(16)).join('');
    const attr = (o) => Object.entries(o).map(([key, v]) => ({ key, value: typeof v === 'number' ? { intValue: String(v) } : { stringValue: v } }));
    const trace_id = hex(32), root = hex(16), bad = status >= 500, spans = [];
    // (whole milliseconds and the rest apart: nanoseconds since 1970 do not fit in a double)
    const nano = (at) => { const t = ts + at, whole = Math.floor(t); return String(BigInt(whole) * 1000000n + BigInt(Math.floor((t - whole) * 1e6))); };
    const span = (spanId, parentSpanId, name, kind, at, len, attrs, error) => spans.push({ traceId: trace_id, spanId, parentSpanId, name, kind,
      startTimeUnixNano: nano(at), endTimeUnixNano: nano(at + len), attributes: attr(attrs), status: error ? { code: 2, message: error } : {} });
    span(root, '', `${method} ${route}`, 2, 0, ms, { 'http.request.method': method, 'http.route': route, 'http.response.status_code': status, 'http.response.body.size': size }, bad ? `HTTP ${status}` : '');
    if (service === 'api') {
      const auth = ms * r.between(0.02, 0.08), work = ms * r.between(0.55, 0.85), load = hex(16), table = route.split('/').filter((p) => /^[a-z]+$/.test(p) && p !== 'api').pop() ?? 'workspaces';
      span(hex(16), root, 'check session', 1, ms * 0.01, auth, {});
      span(load, root, `load ${table}`, 1, ms * 0.01 + auth, work, {}, bad ? 'query failed' : '');
      const n = r.int(1, 3);
      for (let i = 0; i < n; i++) span(hex(16), load, `SELECT ${table}`, 1, ms * 0.01 + auth + (work * i) / n, (work / n) * 0.92, { 'db.system.name': 'postgresql', 'db.query.text': `SELECT * FROM ${table} WHERE workspace_id = $1` }, bad && i === n - 1 ? 'server closed the connection' : '');
      span(hex(16), root, 'write response', 1, ms * 0.02 + auth + work, Math.max(0.01, ms * 0.96 - auth - work), { 'response.bytes': size });
    } else span(hex(16), root, 'render', 1, ms * 0.1, ms * 0.8, {});
    this.out('traces', { ts: Math.round(ts), otlp: { resource: { attributes: attr({ 'service.name': service, 'host.name': host }) }, scopeSpans: [{ spans }] } });
    return { trace_id, span_id: root };
  }

  vendor(ts, key) {
    const r = this.rand, [service, method, median, sigma] = VENDORS[key];
    const inc = this.incidentAt(ts), db = key.startsWith('postgresql');
    const hit = inc && (db ? inc.kind === 'db' : inc.kind === 'vendor' && !key.startsWith('S3'));
    let ms = r.lognormal(median, sigma), status = 200;
    if (hit && r.chance(0.5)) { status = r.weighted([[503, 4], [db ? 500 : 429, 4], [504, 2]]); ms = status === 504 ? r.between(9000, 10_500) : ms * 2; }
    else if (!db && r.chance(0.006)) status = r.weighted([[500, 3], [429, 3], [503, 2]]);
    const host = r.pick(hostsOf(service));
    ms = Math.round(ms * 10) / 10;
    this.out('requests', { ts: Math.round(ts), service, host, kind: 'vendor', method, route: key, status, duration_ms: ms, bytes: db ? 0 : Math.round(r.lognormal(1800, 0.8)) });
    if (status >= 400) {
      this.out('logs', { ts: Math.round(ts + ms), service, host, level: 'warn', message: `${key} answered ${status}${status === 429 ? ' (rate limited)' : ''}; will retry`, attrs: { vendor: key.split(':')[0], status, duration_ms: ms } });
    }
    return ms;
  }

  /** A background job: queued now, processed by the worker a little later. */
  job(ts, name) {
    const at = ts + this.rand.between(200, 4000) + this.queue * 150;
    this.queue++;
    const res = this.request(at, `PROCESS jobs ${name}`, true);
    if (name === 'send-email') this.vendor(at + 20, 'Postmark: send email');
    else if (name === 'export') { this.vendor(at + 30, 'postgresql: SELECT app.events'); this.vendor(at + res.ms * 0.8, 'S3: put object'); this.vendor(at + res.ms, 'Postmark: send email'); }
    else this.vendor(at + 30, 'postgresql: INSERT app.usage_daily');
  }

  ref() {
    let s = '';
    for (let i = 0; i < 6; i++) s += REF_ALPHABET[this.rand.int(0, REF_ALPHABET.length - 1)];
    return `${s.slice(0, 4)}-${s.slice(4)}`;
  }

  // ── one visit ──
  session(start) {
    const w = this, r = this.rand;
    let p = this.arrival(start);
    this.sessions++;
    p.visits++;
    const sid = `s-${r.id36(12)}`;
    // Cookieless ids rotate daily on the real server; the simulated visitor does too.
    const visitor = `v-${p.key}-${utcDay(start)}`;
    const src = r.weighted(SOURCES.map(([, wt, s]) => [s, (p.visits > 1 || p.user) && !s.referrer && !s.referrers && !s.utm_source ? wt * 3 : wt]));
    const referrer = src.referrers ? r.pick(src.referrers) : src.referrer;
    let signedIn = !!p.user && r.chance(0.85);
    let t = start, path = '/', pageAt = start, count = 0, hard = true;

    const base = () => ({
      ts: Math.round(t), site: w.site, name: '', visitor, user_id: signedIn ? p.user : undefined, session: sid,
      platform: 'web', hostname: 'example.com', path, referrer,
      country: p.home.country, region: p.home.region, city: p.home.city, lat: p.home.lat, lng: p.home.lng,
      device: p.device, browser: p.browser, os: p.os, lang: p.lang,
      utm_source: src.utm_source, utm_medium: src.utm_medium, utm_campaign: src.utm_campaign,
    });
    const emit = (name, extra) => { count++; w.out('events', { ...base(), name, ...extra }); };
    const wait = (median, sigma = 0.6) => { t += Math.min(15 * 6e4, r.lognormal(median, sigma) * 1000); };
    const req = (key, dt = 0) => w.request(t + dt, key, signedIn ? p.user : null);
    /** Leave the page in view: its `engage` (and, after a full page load, its web vitals), as the tracker sends them. */
    const leave = () => {
      const visible = Math.max(400, (t - pageAt) * r.between(0.75, 1));
      const deep = path.startsWith('/blog/') || path.startsWith('/docs/') ? r.between(35, 100) : path.startsWith('/app/') ? r.between(40, 100) : r.between(20, 100);
      emit('engage', { duration_ms: Math.round(visible), scroll: Math.round(Math.min(100, deep)) });
      if (hard) {
        const slow = p.device === 'desktop' ? 1 : 1.7;
        emit('web_vital', { value: Math.round(r.lognormal(1100 * slow, 0.45)), props: { metric: 'LCP' } });
        if (r.chance(0.5)) emit('web_vital', { value: Math.round(Math.max(0, r.lognormal(0.03, 1.1) - 0.01) * 1e4) / 1e4, props: { metric: 'CLS' } });
        if (r.chance(0.3)) emit('web_vital', { value: Math.round(r.lognormal(90 * slow, 0.6) / 8) * 8, props: { metric: 'INP' } });
        hard = false;
      }
    };
    /** Go to a page. Marketing pages are full page loads; inside the app it is client-side navigation. */
    const go = (to) => {
      const wasApp = path.startsWith('/app/'), isApp = to.startsWith('/app/');
      if (count) { leave(); t += r.between(40, 400); }
      path = to; pageAt = t;
      if (!isApp || !wasApp || !count) {
        hard = true;
        const route = isApp ? 'GET /app/*' : to.startsWith('/blog/') ? 'GET /blog/:slug' : to.startsWith('/docs/') ? 'GET /docs/:page' : `GET ${to}`;
        if (ROUTES[route]) req(route, -r.between(60, 300));
        if (isApp) req('GET /api/v1/me', 40);
      }
      emit('pageview');
      if (r.chance(0.004)) emit('js_error', { props: { message: r.pick(JS_ERRORS), source: 'https://example.com/assets/app.js', line: r.int(1, 900) } });
    };

    // A crawler or a link-preview bot: one page, nothing else.
    if (r.chance(0.02)) {
      p = { ...p, device: 'bot', browser: r.pick(['Googlebot', 'bingbot', 'Slackbot', 'LinkedInBot']), os: 'Other', user: null };
      signedIn = false;
      path = r.chance(0.5) ? `/blog/${r.pick(BLOG)}` : r.pick(['/', '/pricing', '/features', `/docs/${r.pick(DOCS)}`]);
      req(path.startsWith('/blog/') ? 'GET /blog/:slug' : path.startsWith('/docs/') ? 'GET /docs/:page' : `GET ${path}`);
      emit('pageview');
      return count;
    }

    const signIn = (how) => {
      // how: 'signup' | 'login'
      if (path !== `/${how}`) go(`/${how}`);
      wait(how === 'signup' ? 24 : 9);
      if (r.chance(how === 'signup' ? 0.35 : 0.06)) return false;                       // gave up at the form
      const method = r.weighted([['email', 55], ['google', 33], ['github', 12]]);
      const res = req(how === 'signup' ? 'POST /api/v1/auth/signup' : 'POST /api/v1/auth/login');
      t += res.ms;
      if (!res.ok) return false;
      if (how === 'signup') {
        w.join(p);
        signedIn = true;
        emit('signup', { props: { method, plan: 'trial' } });
        w.job(t, 'send-email');
        w.out('logs', { ts: Math.round(t), service: 'api', host: res.host, level: 'info', message: 'account created', attrs: { user: p.user, method } });
      } else {
        signedIn = true;
        emit('login', { props: { method } });
      }
      return true;
    };

    const viewReport = (rep, source) => {
      go(`/app/reports/${rep.id}`);
      const res = req('GET /api/v1/reports/:id', 20);
      if (!res.ok) { wait(3); return; }
      const run = req('POST /api/v1/reports/:id/run', 40 + res.ms);
      w.vendor(t + 45 + res.ms, 'postgresql: SELECT app.reports');
      if (r.chance(0.5)) w.vendor(t + 50 + res.ms, 'postgresql: SELECT app.events');
      t += res.ms + run.ms + 40;
      if (!run.ok) { wait(4); return; }
      emit('report_viewed', { value: rep.rows, props: { reportId: rep.id, kind: rep.kind, source } });
      wait(35, 0.8);
      if (r.chance(0.09) && req('POST /api/v1/exports').ok) {
        emit('export', { value: rep.rows, props: { reportId: rep.id, format: r.weighted([['csv', 60], ['xlsx', 28], ['pdf', 12]]) } });
        w.job(t, 'export');
        wait(5);
      }
    };

    const billing = () => {
      go('/app/settings/billing');
      req('GET /api/v1/billing/subscription', 30); w.vendor(t + 40, 'Stripe: retrieve subscription');
      wait(14);
      if (p.plan || !r.chance(0.3)) return;
      const plan = r.weighted([['starter', 60], ['team', 30], ['business', 10]]), interval = r.chance(0.7) ? 'monthly' : 'yearly';
      emit('checkout_started', { value: PLANS[plan], props: { plan, interval } });
      const res = req('POST /api/v1/billing/checkout');
      const stripe = w.vendor(t + 20, 'Stripe: create checkout session');
      t += Math.max(res.ms, stripe);
      if (!res.ok) return;
      wait(40);                                         // on the payment provider's page
      if (!r.chance(0.62)) return;                      // abandoned there
      req('POST /webhooks/stripe', -200);
      p.plan = plan;
      emit('upgrade', { value: PLANS[plan], props: { plan, interval } });
      w.job(t, 'send-email');
      w.out('logs', { ts: Math.round(t), service: 'api', host: res.host, level: 'info', message: `subscription started: ${plan} (${interval})`, attrs: { user: p.user, plan, interval } });
    };

    const app = () => {
      if (!path.startsWith('/app/')) { go('/app/dashboard'); req('GET /api/v1/dashboard', 60); wait(8); }
      if (!p.projects) {                                // a new account's first minutes
        go('/app/projects'); wait(20);
        if (r.chance(0.7) && req('POST /api/v1/projects').ok) { p.projects = 1; emit('project_created', { props: { template: r.weighted([['blank', 40], ['sales', 25], ['marketing', 20], ['support', 15]]), first: true } }); wait(15); }
        else return;
      }
      let steps = 0;
      while (steps++ < 12 && count < 70) {
        const next = r.weighted([['report', 40], ['dashboard', 12], ['reports', 10], ['search', 9], ['projects', 8], ['team', 3], ['settings', 2],
          ['billing', p.plan ? 1 : 2.5], ['leave', 16 + steps * 4]]);
        if (next === 'leave') break;
        if (next === 'report') viewReport(w.report(), path === '/app/dashboard' ? 'dashboard' : path === '/app/search' ? 'search' : r.weighted([['link', 50], ['share', 30], ['email', 20]]));
        else if (next === 'dashboard') { go('/app/dashboard'); req('GET /api/v1/dashboard', 30); wait(14); }
        else if (next === 'reports') { go('/app/reports'); req('GET /api/v1/reports', 30); wait(10); }
        else if (next === 'search') {
          go('/app/search'); wait(5);
          if (req('GET /api/v1/search').ok) emit('search', { props: { scope: r.weighted([['all', 40], ['reports', 30], ['projects', 15], ['people', 8], ['docs', 7]]), results: Math.max(0, Math.round(r.lognormal(14, 0.9)) - 3) } });
          wait(6);
        } else if (next === 'projects') {
          go('/app/projects'); req('GET /api/v1/projects', 30); wait(9);
          if (r.chance(0.2) && req('POST /api/v1/projects').ok) { p.projects++; emit('project_created', { props: { template: r.weighted([['blank', 40], ['sales', 25], ['marketing', 20], ['support', 15]]) } }); wait(12); }
          else if (r.chance(0.5)) { req('GET /api/v1/projects/:id', 20); wait(10); }
        } else if (next === 'team') {
          go('/app/team'); req('GET /api/v1/team', 30); wait(10);
          if (r.chance(0.4) && req('POST /api/v1/invites').ok) { emit('invite_sent', { props: { role: r.weighted([['member', 70], ['viewer', 20], ['admin', 10]]) } }); w.job(t, 'send-email'); }
        } else if (next === 'settings') { go('/app/settings'); wait(12); }
        else billing();
      }
    };

    // ── landing ──
    if (signedIn) {
      // Someone with an account and a live session: straight into the app.
      go(r.chance(0.75) ? '/app/dashboard' : `/app/reports/${w.report().id}`);
      if (path === '/app/dashboard') req('GET /api/v1/dashboard', 60);
      wait(6);
      app();
    } else if (p.user) {
      // Has an account, signed out: the login page, sometimes by way of the home page.
      if (r.chance(0.4)) { go('/'); wait(4); }
      if (signIn('login')) app();
    } else {
      const entry = src.pricing && r.chance(0.6) ? '/pricing' : src.blog && r.chance(0.75) ? `/blog/${r.pick(BLOG)}`
        : r.weighted([['/', 44], [`/blog/${r.pick(BLOG)}`, 16], ['/pricing', 12], [`/docs/${r.pick(DOCS)}`, 12], ['/features', 9], ['/signup', 3], ['/changelog', 2], ['/about', 2]]);
      go(entry);
      wait(entry.startsWith('/blog/') ? 45 : 12, 0.7);
      if (r.chance(0.36)) { leave(); return count; }            // a bounce
      let steps = 0;
      while (steps++ < 8) {
        const next = r.weighted([['/pricing', path === '/pricing' ? 0 : 20], ['/features', path === '/features' ? 0 : 12], ['/', path === '/' ? 0 : 6], ['docs', 12], ['blog', 8],
          ['outbound', 3], ['download', 1.5], ['signup', path === '/pricing' ? 14 : 4], ['leave', 22 + steps * 6]]);
        if (next === 'leave') break;
        if (next === 'signup') { if (signIn('signup')) app(); break; }
        if (next === 'outbound') { emit('outbound', { props: { url: r.pick(OUTBOUND) } }); if (r.chance(0.6)) break; wait(20); continue; }
        if (next === 'download') { emit('download', { props: { url: `https://example.com/files/${r.pick(DOWNLOADS)}` } }); wait(8); continue; }
        go(next === 'docs' ? `/docs/${r.pick(DOCS)}` : next === 'blog' ? `/blog/${r.pick(BLOG)}` : next);
        wait(next === 'docs' || next === 'blog' ? 40 : 16, 0.7);
      }
    }
    leave();
    return count;
  }

  // ── hosts: a metric sample every 10 s, and the services' own chatter ──
  tick(ts) {
    const o = this.ops;
    if (!this.metrics) {
      this.metrics = HOSTS.map((h, i) => ({ ...h, db: h.service === 'postgres', cpu: 0, mem: h.service === 'postgres' ? 44 : 52 + i * 2, load: 0.2, load5: 0.2, disk: h.service === 'postgres' ? 47 : 28 + i * 2, pool: 3, wobble: 0 }));
    }
    const load = diurnal(ts) * Math.min(3, Math.max(0.4, EPS / 15) ** 0.5);
    const inc = this.incidentAt(ts);
    const drift = (cur, target, pull, noise) => cur + (target - cur) * pull + o.normal() * noise;
    const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));
    // The worker drains its queue; a database incident backs it up.
    this.queue = clamp(this.queue * (inc && inc.kind === 'db' ? 1.05 : 0.45) - 1 + o.between(0, 2), 0, 400);
    for (const m of this.metrics) {
      const hurt = inc && (inc.kind === 'db' ? m.db || inc.host === m.host : inc.host === m.host);
      const weight = m.service === 'api' ? 15 : m.service === 'web' ? 7 : m.db ? 11 : 9;
      m.wobble = drift(m.wobble, 0, 0.08, 0.6);
      m.cpu = clamp(drift(m.cpu, 6 + load * weight + m.wobble * 3 + (hurt ? 38 : 0) + (m.service === 'worker' ? Math.min(30, this.queue) : 0), 0.35, 1.4), 0.5, 99);
      m.mem = clamp(drift(m.mem, (m.db ? 46 : 58) + load * 4 + (hurt ? 9 : 0), 0.04, 0.25), 10, 97);
      m.load = clamp(drift(m.load, m.cpu / 55 + (hurt ? 1.8 : 0), 0.25, 0.04), 0.01, 16);
      m.load5 = clamp(drift(m.load5, m.load, 0.05, 0.01), 0.01, 16);
      m.disk = clamp(m.disk + (m.db ? 0.0004 : 0.00008) * load + (o.chance(0.0004) ? -1.5 : 0), 5, 95);
      const net = (m.db ? 240e3 : m.service === 'web' ? 520e3 : 380e3) * load * (hurt ? 0.5 : 1);
      const row = (name, value, tags) => this.out('metrics', { ts, name, host: m.host, service: m.service, tags: { region: 'eu-west', ...tags }, value });
      // The names the Featherstat agent reports for a host.
      row('system.cpu.user', +m.cpu.toFixed(2));
      row('system.mem.used_pct', +m.mem.toFixed(2));
      row('system.load.1', +m.load.toFixed(2));
      row('system.load.5', +m.load5.toFixed(2));
      row('system.disk.used_pct', +m.disk.toFixed(3));
      // Bytes moved during this 10 s sample (not a running counter).
      row('system.net.rx_bytes', Math.round(net * o.between(0.8, 1.25)));
      row('system.net.tx_bytes', Math.round(net * (m.db ? 5.5 : 3.4) * o.between(0.8, 1.25)));
      // And two the application reports about itself.
      if (m.service === 'api') {
        m.pool = clamp(drift(m.pool, 2 + load * 4 + (hurt && inc.kind === 'db' ? 16 : 0), 0.4, 0.9), 0, 20);
        row('db.pool.active', Math.round(m.pool));
        if (m.pool >= 19) this.out('logs', { ts, service: 'api', host: m.host, level: 'warn', message: `database pool saturated: ${Math.round(m.pool)}/20 connections in use`, attrs: { active: Math.round(m.pool), max: 20 } });
      }
      if (m.service === 'worker') row('queue.depth', Math.round(this.queue));
    }
    // Background work and chatter.
    if (ts % 60_000 === 0 && o.chance(0.5)) this.job(ts, 'usage-rollup');
    const log = (service, level, message, attrs) => this.out('logs', { ts: ts + o.int(0, 9000), service, host: o.pick(hostsOf(service)), level, message, attrs });
    if (o.chance(0.3)) log('worker', 'info', `heartbeat: ${Math.round(this.queue)} job(s) waiting`, { queue: Math.round(this.queue) });
    if (o.chance(0.011)) log('worker', 'info', `scheduled reports: ${o.int(0, 12)} sent, ${o.int(0, 2)} skipped`, { job: 'scheduled-reports' });
    if (o.chance(0.004)) log('api', 'info', `expired ${o.int(1, 40)} sessions`, { job: 'cleanup' });
    if (o.chance(0.002)) log('worker', 'warn', 'exchange-rate refresh failed; keeping yesterday\'s rates', { error: 'TimeoutError: read timed out' });
    if (o.chance(0.004)) log('api', 'warn', `could not record a view of report ${o.id36(8)}`, { error: 'DeadlockDetected: deadlock detected' });
    if (o.chance(0.006)) log('api', 'debug', `cache miss for report definition ${o.id36(8)}`, {});
    if (o.chance(0.01)) log('web', o.chance(0.8) ? 'info' : 'warn', o.pick(['upstream response is buffered to a temporary file', 'GET /assets/app-4f1c9b.js 200', 'client closed connection while waiting for request', 'GET /robots.txt 200']), { logger: 'nginx' });
    if (inc && ts - inc.from < 10_000) log('api', 'error', inc.kind === 'db' ? 'connection to db-1.internal:5432 lost; reconnecting' : inc.kind === 'reports' ? 'report queries are timing out; falling back to cached results' : 'payment provider errors above 30% for the last 10 s', { incident: inc.kind });
  }
}

// ───────────────────────────── generation over time ─────────────────────────────

/** Average `events` rows per session, measured on a throwaway world so --eps can be honoured. */
function calibrate(seed) {
  const w = new World(seed ^ 0x9e3779b9, SITE, 3000);
  w.out = () => {};
  const t0 = Date.UTC(2026, 0, 1);
  let events = 0;
  const n = 4000;
  for (let i = 0; i < n; i++) events += w.session(t0 + (i / n) * 864e5);
  return events / n;
}

class Timeline {
  constructor(world, perSession, sink) {
    this.w = world;
    this.rate = EPS / perSession / 1000;     // sessions per ms at diurnal 1
    this.buckets = new Map();                // second → rows that fall in it
    this.at = 0;                             // generated up to here
    this.flushed = 0;                        // emitted up to this second
    this.sink = sink;
    this.arrivals = new Rand(SEED ^ 0x2545f491);
    world.out = (dataset, row) => {
      // requests, logs and metrics say which project they belong to, like the events do (a
      // sender with a source's ingest key need not: the key decides)
      if (dataset !== 'events' && dataset !== 'traces' && row.site === undefined) row.site = world.site;
      const sec = Math.floor(row.ts / 1000);
      let b = this.buckets.get(sec);
      if (!b) this.buckets.set(sec, (b = []));
      b.push(dataset, row);
    };
  }
  start(ts) { this.at = ts; this.flushed = Math.floor(ts / 1000); this.w.lastTick = Math.floor(ts / 10_000) * 10_000; }
  /** Generate everything that starts before `to`, and hand over every row timestamped before it. */
  advance(to) {
    const STEP = 1000;
    while (this.at < to) {
      const end = Math.min(to, this.at + STEP), span = end - this.at;
      const n = this.arrivals.poisson(this.rate * diurnal(this.at) * span);
      for (let i = 0; i < n; i++) this.w.session(this.at + this.arrivals.f() * span);
      while (this.w.lastTick + 10_000 <= end) { this.w.lastTick += 10_000; this.w.tick(this.w.lastTick); }
      this.at = end;
    }
    const upTo = Math.floor(to / 1000);
    for (let s = this.flushed; s < upTo; s++) {
      const b = this.buckets.get(s);
      if (!b) continue;
      this.buckets.delete(s);
      for (let i = 0; i < b.length; i += 2) this.sink(b[i], b[i + 1]);
    }
    this.flushed = Math.max(this.flushed, upTo);
  }
}

// ───────────────────────────── shipping ─────────────────────────────

const DATASETS = ['events', 'requests', 'logs', 'metrics', 'traces'];   // traces go out as OpenTelemetry
const MAX_BATCH = 5000;
const MAX_QUEUED = 400_000;          // rows held per dataset while the server is away

class Shipper {
  constructor() {
    this.q = Object.fromEntries(DATASETS.map((d) => [d, []]));
    this.busy = Object.fromEntries(DATASETS.map((d) => [d, false]));
    this.retryAt = Object.fromEntries(DATASETS.map((d) => [d, 0]));
    this.backoff = Object.fromEntries(DATASETS.map((d) => [d, 0]));
    this.sent = Object.fromEntries(DATASETS.map((d) => [d, 0]));
    this.accepted = 0; this.errors = 0; this.dropped = 0; this.lastError = '';
    this.lat = [];
    this.window = { sent: 0, events: 0 };
  }
  add(dataset, row) {
    const q = this.q[dataset];
    q.push(row);
    // Server away for a long time: keep the newest rows. (Not while a batch from the front is in flight.)
    if (q.length > MAX_QUEUED && !this.busy[dataset]) { this.dropped += q.length - MAX_QUEUED; q.splice(0, q.length - MAX_QUEUED); }
  }
  queued() { return DATASETS.reduce((n, d) => n + this.q[d].length, 0); }
  /** Post what is waiting; one request in flight per dataset. Never throws. */
  async drain(dataset, { all = false } = {}) {
    if (this.busy[dataset]) return;
    this.busy[dataset] = true;
    try {
      do {
        const q = this.q[dataset];
        if (!q.length || Date.now() < this.retryAt[dataset]) break;
        const batch = q.slice(0, MAX_BATCH);
        const t0 = performance.now();
        let problem = '';
        try {
          const res = await fetch(dataset === 'traces' ? `${BASE}/v1/traces` : `${BASE}/api/ingest/${dataset}`, {
            method: 'POST',
            headers: { 'content-type': 'application/json', ...(TOKEN ? { authorization: `Bearer ${TOKEN}` } : {}) },
            body: JSON.stringify(dataset === 'traces' ? { resourceSpans: batch.map((t) => t.otlp) } : { [dataset]: batch }),
            signal: AbortSignal.timeout(15_000),
          });
          const text = await res.text();
          if (res.ok) {
            let n = batch.length;
            try { const j = JSON.parse(text); if (typeof j.accepted === 'number') n = j.accepted; } catch { /* a 2xx without the body still counts */ }
            this.accepted += n;
          } else {
            let why = text.slice(0, 160);
            try { why = JSON.parse(text).error ?? why; } catch { /* not JSON */ }
            problem = `${res.status} ${why}`.trim();
            // A batch the server refuses outright will never be accepted: do not resend it for ever.
            if (res.status >= 400 && res.status < 500 && ![401, 403, 408, 429].includes(res.status)) {
              q.splice(0, batch.length); this.dropped += batch.length;
            }
          }
        } catch (e) {
          problem = e?.cause?.code ?? (e?.name === 'TimeoutError' ? 'timeout' : String(e?.message ?? e));
        }
        if (problem) {
          this.errors++;
          this.lastError = `${dataset}: ${problem}`;
          this.backoff[dataset] = Math.min(30_000, Math.max(1000, this.backoff[dataset] * 2));
          this.retryAt[dataset] = Date.now() + this.backoff[dataset] * (0.75 + Math.random() * 0.5);
          break;
        }
        this.lat.push(performance.now() - t0);
        if (this.lat.length > 4000) this.lat.splice(0, 2000);
        this.backoff[dataset] = 0; this.retryAt[dataset] = 0;
        q.splice(0, batch.length);
        this.sent[dataset] += batch.length;
        this.window.sent += batch.length;
        if (dataset === 'events') this.window.events += batch.length;
      } while (all);
    } finally { this.busy[dataset] = false; }
  }
  drainAll(opts) { return Promise.all(DATASETS.map((d) => this.drain(d, opts))); }
  waiting() { return Math.max(0, ...DATASETS.map((d) => (this.q[d].length ? this.retryAt[d] - Date.now() : 0))); }
  status(seconds, note = '') {
    const l = this.lat.slice().sort((a, b) => a - b), pct = (p) => (l.length ? l[Math.min(l.length - 1, Math.floor(l.length * p))] : 0);
    const s = this.sent, clock = new Date().toTimeString().slice(0, 8);
    const line = `[${clock}] sent ${s.events} ev / ${s.requests} req / ${s.logs} log / ${s.metrics} met / ${s.traces} traces` +
      ` | accepted ${this.accepted} | errors ${this.errors}${this.dropped ? ` (dropped ${this.dropped})` : ''}` +
      ` | ingest p50 ${pct(0.5).toFixed(1)} ms p95 ${pct(0.95).toFixed(1)} ms` +
      ` | ${(this.window.events / seconds).toFixed(1)} ev/s, ${(this.window.sent / seconds).toFixed(0)} rows/s` +
      ` | queued ${this.queued()}${note}${this.waiting() > 0 ? ` | retrying after: ${this.lastError}` : ''}`;
    this.window = { sent: 0, events: 0 };
    this.lat.length = Math.min(this.lat.length, 2000);
    process.stdout.write(line + '\n');
  }
}

// ───────────────────────────── main ─────────────────────────────

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let stopping = false;
process.on('SIGINT', () => { if (stopping) process.exit(130); stopping = true; });
process.on('SIGTERM', () => { stopping = true; });

/** The "Demo" dashboard is built on this simulator's event names: add it once, if the server lets us. */
async function addDemoDashboard() {
  try {
    const doc = JSON.parse(await readFile(new URL('../src/demo_dashboard.json', import.meta.url), 'utf8'));
    const url = `${BASE}/api/dashboards/${doc.id}`;
    // the header the dashboard itself sends with every change (the server's CSRF rule)
    const headers = { 'content-type': 'application/json', 'x-featherstat-csrf': '1', ...(TOKEN ? { authorization: `Bearer ${TOKEN}` } : {}) };
    const have = await fetch(url, { headers, signal: AbortSignal.timeout(5000) });
    if (have.status !== 404) return have.ok ? '' : `not added: the server answered ${have.status} (it has accounts, and this script has none). The dashboard is src/demo_dashboard.json`;
    const put = await fetch(url, { method: 'PUT', headers, body: JSON.stringify(doc), signal: AbortSignal.timeout(5000) });
    return put.ok ? `added "${doc.title}"` : `not added (${put.status})`;
  } catch (e) { return `not added (${e?.cause?.code ?? e?.message ?? e})`; }
}

async function main() {
  if (!argv['no-dashboard']) {
    const note = await addDemoDashboard();
    if (note) process.stdout.write(`demo dashboard: ${note}\n`);
  }
  const perSession = calibrate(SEED);
  const sessionsPerDay = (EPS / perSession) * 86_400;
  const members = Math.min(150_000, Math.max(400, Math.round(sessionsPerDay * MEMBER_SHARE * MEMBER_VISIT_EVERY_DAYS)));
  const world = new World(SEED, SITE, members);
  const ship = new Shipper();
  const line = new Timeline(world, perSession, (d, row) => ship.add(d, row));
  process.stdout.write(`simulate → ${BASE}  site=${SITE}  eps=${EPS}  seed=${SEED}  token=${TOKEN ? 'yes' : 'no'}` +
    `  (${perSession.toFixed(1)} events/session, ${(EPS / perSession * 60).toFixed(1)} sessions/min on average, ${members} accounts)\n`);

  let lastStatus = Date.now();
  const report = (note) => { const now = Date.now(); if (now - lastStatus >= 5000) { ship.status((now - lastStatus) / 1000, note); lastStatus = now; } };

  const began = Date.now();
  line.start(began - BACKFILL_MS);

  // History first: generated a few simulated minutes at a time, posted in big batches.
  if (BACKFILL_MS > 0) {
    process.stdout.write(`backfill: ${argv.backfill} of history ending now\n`);
    const CHUNK = 5 * 60_000;
    while (!stopping && line.at < Date.now() - 1000) {
      line.advance(Math.min(Date.now() - 1000, line.at + CHUNK));
      // Drain as we go so memory stays flat; wait out a server that is down.
      while (!stopping && ship.queued() >= MAX_BATCH) {
        await ship.drainAll({ all: true });
        const from = began - BACKFILL_MS;
        report(` | backfill ${(((line.at - from) / (Date.now() - from)) * 100).toFixed(0)}%`);
        // Still full: the server is away. Wait for the backoff, then try again.
        if (ship.queued() >= MAX_BATCH) await sleep(Math.min(Math.max(ship.waiting(), 100), 1000));
      }
      await new Promise((r) => setImmediate(r));   // let Ctrl-C through
    }
    await ship.drainAll({ all: true });
    ship.status(Math.max(1, (Date.now() - lastStatus) / 1000), ' | backfill done');
    lastStatus = Date.now();
  }

  // Live: once a second, generate up to now and post one batch per dataset.
  const liveFrom = Date.now();
  while (!stopping && Date.now() - liveFrom < DURATION_MS) {
    line.advance(Date.now());
    ship.drainAll({ all: ship.queued() > MAX_BATCH });   // not awaited: a slow server must not stall the clock
    report('');
    await sleep(1000 - (Date.now() % 1000));
  }

  // Leaving: one last try for what is queued, then the totals.
  line.advance(Date.now());
  await Promise.race([ship.drainAll({ all: true }), sleep(5000)]);
  ship.status(Math.max(1, (Date.now() - lastStatus) / 1000), ' | stopped');
}

main().catch((e) => { process.stderr.write(`simulate: ${e?.stack ?? e}\n`); process.exit(1); });
