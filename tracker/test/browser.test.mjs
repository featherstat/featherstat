#!/usr/bin/env node
// The tracker in a real browser, against a real server.
//
//   npm run test:browser          (in tracker/)      or      node tracker/test/browser.test.mjs
//
// Starts a Featherstat server on its own port and database, serves a few real
// pages (from another origin, as in production) that load the built dist/t.js,
// drives headless Chrome over the DevTools protocol, and checks the rows that
// land in the database through POST /api/rows. Node 22, no dependencies.
//
//   FS_BIN       server binary                 (default ../../target/release/featherstat)
//   CHROME       Chrome / Chromium executable  (default: the usual install paths)
//   FS_PORT      server port (default 7731); the pages are served on FS_PORT + 1
//   FS_TEST_DB   database file                 (default <repo>/data/t-rel-browser.duckdb, deleted afterwards)
//   CHROME_ARGS  extra Chrome flags, e.g. --no-sandbox on CI runners
//   FS_KEEP=1    keep the database and print the server log
//
// navigator.webdriver: the tracker sends nothing when it is true, and Chrome
// sets it for any DevTools-driven session. The test starts Chrome with
// --disable-blink-features=AutomationControlled, which leaves it false, so the
// production code path runs unmodified; one scenario turns it back on (CDP
// Emulation.setAutomationOverride) and checks that nothing is sent.

import { spawn } from 'node:child_process';
import { createServer } from 'node:http';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, '..', '..');
const BIN = resolve(process.env.FS_BIN || join(repo, 'target', 'release', 'featherstat'));
const PORT = Number(process.env.FS_PORT || 7731);
const PAGES_PORT = PORT + 1;
const DB = resolve(process.env.FS_TEST_DB || join(repo, 'data', 't-rel-browser.duckdb'));
const API = `http://127.0.0.1:${PORT}`;
const PAGES = `http://127.0.0.1:${PAGES_PORT}`;
const OTHER_HOST = `http://localhost:${PAGES_PORT}`;   // same server, another host: an "outbound" link that stays on this machine
const RUN = Date.now().toString(36);
const TRACKER = readFileSync(join(here, '..', 'dist', 't.js'), 'utf8');
const CHROME = process.env.CHROME || [
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
  '/Applications/Chromium.app/Contents/MacOS/Chromium',
  '/usr/bin/google-chrome', '/usr/bin/google-chrome-stable', '/usr/bin/chromium', '/usr/bin/chromium-browser',
].find((p) => existsSync(p));
// A stock desktop user agent: headless Chrome announces itself as "HeadlessChrome", which the server (rightly) drops as a bot.
const UA = 'Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36';

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const children = [];
let serverLog = '';

// ───────────────────────────── the Featherstat server ─────────────────────────────

let server = null;
async function startServer() {
  const env = Object.fromEntries(Object.entries(process.env).filter(([k]) => !k.startsWith('FEATHERSTAT_')));
  mkdirSync(dirname(DB), { recursive: true });
  server = spawn(BIN, ['--db', DB, '--threads', '1', '--memory-mb', '512', 'serve', '--demo', '--port', String(PORT), '--bind', '127.0.0.1'],
    { env, cwd: repo, stdio: ['ignore', 'pipe', 'pipe'] });
  children.push(server);
  const me = server;
  me.stdout.on('data', (b) => { serverLog += b; });
  me.stderr.on('data', (b) => { serverLog += b; });
  me.exited = new Promise((r) => me.on('exit', r));
  for (let i = 0; i < 150; i++) {
    if (me.exitCode !== null) throw new Error(`the server exited at start:\n${serverLog}`);
    try { if ((await fetch(`${API}/api/health`, { signal: AbortSignal.timeout(1000) })).ok) return; } catch { /* not up yet */ }
    await sleep(100);
  }
  throw new Error(`the server did not answer on ${API}:\n${serverLog}`);
}
async function stopServer() {
  if (!server) return;
  const s = server;
  server = null;
  s.kill('SIGTERM');
  await Promise.race([s.exited, sleep(8000).then(() => s.kill('SIGKILL'))]);
}

/** Rows of one site, oldest first, as objects. */
async function rows(site) {
  const res = await fetch(`${API}/api/rows`, {
    method: 'POST', headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ dataset: 'events', from: Date.now() - 2 * 3600e3, to: Date.now() + 60e3, filter: `site:${site}`, limit: 1000 }),
  });
  if (!res.ok) throw new Error(`POST /api/rows answered ${res.status}: ${await res.text()}`);
  const j = await res.json();
  return j.rows.map((r) => Object.fromEntries(j.columns.map((c, i) => [c, r[i]]))).reverse();
}
/** Poll until `pred(rows)` holds (rows are written twice a second); returns the rows either way. */
async function until(site, pred, ms = 6000) {
  const end = Date.now() + ms;
  let got = [];
  for (;;) {
    try { got = await rows(site); if (pred(got)) return got; } catch (e) { if (Date.now() > end) throw e; }
    if (Date.now() > end) return got;
    await sleep(200);
  }
}
const named = (rs, name) => rs.filter((r) => r.name === name);

// ───────────────────────────── the pages ─────────────────────────────

// Any path answers the same small app page; the query string configures the tracker tag.
function page(url) {
  const q = url.searchParams;
  const attrs = [`data-site="${q.get('site')}"`, `data-api="${API}"`];
  if (q.get('exclude')) attrs.push(`data-exclude="${q.get('exclude')}"`);
  return `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Tracker browser test</title>
<style>body{margin:0;font:16px system-ui}header{position:fixed;top:0;left:0;right:0;height:60px;background:#eee;display:flex;gap:16px;align-items:center;padding:0 16px}main{height:4000px;padding-top:80px}</style>
${q.get('disabled') ? '<script>window.featherstatDisabled = true;</script>' : ''}
${q.get('stub') ? `<script>window.featherstat=window.featherstat||function(){(featherstat.q=featherstat.q||[]).push(arguments)};
featherstat('identify', 'u-hash-1');
featherstat('track', 'queued_before_load', { when: 'pre-load' });</script>` : ''}
<script>addEventListener('pageshow', function (e) { if (e.persisted) window.__persisted = true; });</script>
<script defer src="/t.js" ${attrs.join(' ')}></script>
</head><body>
<header>
  <button id="cta" data-fs-event="cta_click" data-fs-prop-where="hero" data-fs-prop-plan="pro"><span id="cta-inner">Start trial</span></button>
  <a id="out" href="${OTHER_HOST}/elsewhere/page?token=secret#frag">An outbound link</a>
  <a id="in" href="/app/other?site=${q.get('site')}">An internal link</a>
</header>
<main>A tall page.</main>
</body></html>`;
}
const pages = createServer((req, res) => {
  const url = new URL(req.url, PAGES);
  if (url.pathname === '/t.js') { res.writeHead(200, { 'content-type': 'application/javascript', 'cache-control': 'no-store' }); res.end(TRACKER); return; }
  if (url.pathname === '/favicon.ico') { res.writeHead(204); res.end(); return; }
  res.writeHead(200, { 'content-type': 'text/html; charset=utf-8', 'cache-control': 'no-store' });
  res.end(url.pathname.startsWith('/elsewhere') ? '<!doctype html><title>Elsewhere</title><p>Another site.</p>' : page(url));
});

// ───────────────────────────── Chrome over the DevTools protocol ─────────────────────────────

let chrome, ws, profile, nextId = 1;
const pending = new Map();
async function startChrome() {
  if (!CHROME) throw new Error('no Chrome found; set CHROME=/path/to/chrome');
  profile = mkdtempSync(join(tmpdir(), 'fs-tracker-chrome-'));
  chrome = spawn(CHROME, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, `--user-agent=${UA}`,
    '--disable-blink-features=AutomationControlled', '--window-size=1200,800', '--no-first-run', '--no-default-browser-check',
    '--disable-extensions', '--disable-background-networking', '--disable-sync', '--disable-component-update', '--mute-audio',
    ...(process.env.CHROME_ARGS || '').split(/\s+/).filter(Boolean), 'about:blank'],
  { stdio: ['ignore', 'ignore', 'pipe'] });
  children.push(chrome);
  const endpoint = await new Promise((ok, no) => {
    let err = '';
    const t = setTimeout(() => no(new Error(`Chrome did not start:\n${err}`)), 20000);
    chrome.stderr.on('data', (b) => {
      err += b;
      const m = /DevTools listening on (ws:\/\/\S+)/.exec(err);
      if (m) { clearTimeout(t); ok(m[1]); }
    });
    chrome.on('exit', () => no(new Error(`Chrome exited:\n${err}`)));
  });
  ws = new WebSocket(endpoint);
  await new Promise((ok, no) => { ws.onopen = ok; ws.onerror = () => no(new Error('cannot connect to Chrome')); });
  ws.onmessage = (m) => {
    const j = JSON.parse(m.data);
    const p = pending.get(j.id);
    if (!p) return;
    pending.delete(j.id);
    if (j.error) p.no(new Error(`${p.method}: ${j.error.message}`)); else p.ok(j.result);
  };
}
function cdp(method, params = {}, sessionId) {
  const id = nextId++;
  return new Promise((ok, no) => {
    pending.set(id, { ok, no, method });
    ws.send(JSON.stringify({ id, method, params, sessionId }));
  });
}
/** A tab. `tab.eval(js)` runs in the page and returns the (JSON) value. */
async function openTab({ webdriver = false } = {}) {
  const { targetId } = await cdp('Target.createTarget', { url: 'about:blank' });
  const { sessionId } = await cdp('Target.attachToTarget', { targetId, flatten: true });
  const send = (m, p) => cdp(m, p, sessionId);
  await send('Page.enable');
  await send('Runtime.enable');
  if (webdriver) await send('Emulation.setAutomationOverride', { enabled: true });
  const tab = {
    send, targetId,
    async eval(expression) {
      const r = await send('Runtime.evaluate', { expression, returnByValue: true, awaitPromise: true });
      if (r.exceptionDetails) throw new Error(`in page: ${r.exceptionDetails.exception?.description || r.exceptionDetails.text}`);
      return r.result.value;
    },
    async goto(url) {
      await send('Page.navigate', { url });
      for (let i = 0; i < 100; i++) {
        try { if (await tab.eval(`document.readyState == 'complete' && location.href != 'about:blank' && typeof featherstat == 'function' && !!featherstat.track`)) return; } catch { /* navigating */ }
        await sleep(50);
      }
      throw new Error(`the page ${url} did not load the tracker`);
    },
    /** A real mouse click in the middle of the element. */
    async click(selector) {
      const { x, y } = await tab.eval(`(() => { const r = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`);
      for (const type of ['mousePressed', 'mouseReleased']) await send('Input.dispatchMouseEvent', { type, x, y, button: 'left', clickCount: 1 });
    },
    close: () => cdp('Target.closeTarget', { targetId }),
  };
  return tab;
}
/** Everything a page of this origin could have stored. */
const STORED = `(async () => ({
  cookie: document.cookie,
  local: Object.keys(localStorage),
  session: Object.keys(sessionStorage),
  idb: (await indexedDB.databases()).map((d) => d.name),
  caches: await caches.keys(),
}))()`;

// ───────────────────────────── checks ─────────────────────────────

const results = [];
function check(behaviour, ok, detail = '') {
  results.push({ behaviour, ok: !!ok, detail });
  process.stdout.write(`${ok ? 'ok  ' : 'FAIL'}  ${behaviour}${detail ? `  — ${detail}` : ''}\n`);
}
const site = (name) => `bt-${name}-${RUN}`;

async function main() {
  await new Promise((ok) => pages.listen(PAGES_PORT, '127.0.0.1', ok));
  await startServer();
  await startChrome();

  const embedded = await (await fetch(`${API}/t.js`)).text();
  check('the server binary embeds this dist/t.js', embedded === TRACKER, embedded === TRACKER ? '' : 'GET /t.js differs from tracker/dist/t.js: rebuild the server');

  // ── 1. the main flow: stub queue, pageviews, SPA navigation, events, clicks, engage, identify ──
  {
    const s = site('main');
    const tab = await openTab();
    await tab.goto(`${PAGES}/app/home?site=${s}&stub=1&utm_source=newsletter&utm_campaign=launch`);
    check('navigator.webdriver is false in the test browser (production code path)', (await tab.eval('navigator.webdriver')) === false);
    let rs = await until(s, (r) => named(r, 'pageview').length >= 1 && named(r, 'queued_before_load').length >= 1);
    const pv = named(rs, 'pageview');
    check('initial pageview', pv.length === 1 && pv[0].path === '/app/home' && pv[0].browser === 'Chrome' && pv[0].device === 'desktop',
      `${pv.length} pageview(s), path ${pv[0]?.path}, host ${pv[0]?.hostname}, browser ${pv[0]?.browser}, os ${pv[0]?.os}, device ${pv[0]?.device}`);
    check('utm parameters of the landing URL are read', pv[0]?.utm_source === 'newsletter' && pv[0]?.utm_campaign === 'launch', `utm_source=${pv[0]?.utm_source} channel=${pv[0]?.channel}`);
    const queued = named(rs, 'queued_before_load');
    check('queue stub: a track() made before load is replayed', queued.length === 1 && queued[0].props?.when === 'pre-load', JSON.stringify(queued[0]?.props));
    check('queue stub: identify() made before load applies to the first pageview', pv[0]?.user_id === 'u-hash-1', `user_id=${pv[0]?.user_id}`);
    check('queue stub: the pageview comes before the replayed call', pv[0] && queued[0] && pv[0].ts <= queued[0].ts);

    // scroll, stay a while, then navigate within the app
    await tab.eval('window.scrollTo(0, 1300)');
    await sleep(1300);
    const before = await tab.eval(`({ visible: performance.now() - performance.getEntriesByType('navigation')[0].domInteractive, depth: Math.round((window.scrollY + innerHeight) / document.documentElement.scrollHeight * 100) })`);
    await tab.eval(`history.pushState(null, '', '/app/reports?site=${s}')`);
    rs = await until(s, (r) => named(r, 'pageview').length >= 2 && named(r, 'engage').length >= 1);
    const pv2 = named(rs, 'pageview')[1];
    check('SPA navigation: pushState is a pageview', pv2?.path === '/app/reports', `path ${pv2?.path}`);
    const eng = named(rs, 'engage')[0];
    check('engage on SPA navigation: carries the page being left', eng?.path === '/app/home', `path ${eng?.path}`);
    check('engage on SPA navigation: plausible duration', eng && eng.duration_ms >= 1200 && eng.duration_ms <= before.visible + 300, `duration ${eng?.duration_ms} ms, page was visible about ${Math.round(before.visible)} ms`);
    check('engage on SPA navigation: scroll depth', eng && Math.abs(eng.scroll - before.depth) <= 1 && eng.scroll > 20 && eng.scroll < 100, `scroll ${eng?.scroll}%, expected ${before.depth}%`);

    await tab.eval(`history.replaceState(null, '', '/app/reports?site=${s}&tab=2'); history.replaceState(null, '', '/app/reports?site=${s}&tab=3')`);
    await tab.eval(`history.pushState(null, '', location.href)`);
    await tab.eval(`featherstat.track('plan_selected', { plan: 'pro', seats: 5 }, 49.5)`);
    rs = await until(s, (r) => named(r, 'plan_selected').length >= 1);
    await sleep(700);
    rs = await rows(s);
    const custom = named(rs, 'plan_selected')[0];
    check('replaceState on the same path is not a pageview', named(rs, 'pageview').length === 2, `${named(rs, 'pageview').length} pageviews after two replaceState and a same-URL pushState`);
    check('custom event: featherstat.track(name, props, value)', custom && custom.props?.plan === 'pro' && custom.props?.seats === 5 && custom.value === 49.5 && custom.path === '/app/reports', `props ${JSON.stringify(custom?.props)} value ${custom?.value}`);

    await tab.eval(`featherstat.identify('u-hash-2')`);
    await tab.click('#cta-inner');
    rs = await until(s, (r) => named(r, 'cta_click').length >= 1);
    const cta = named(rs, 'cta_click')[0];
    check('data-fs-event click (on a child of the element)', cta && cta.props?.where === 'hero' && cta.props?.plan === 'pro', JSON.stringify(cta?.props));
    check('identify() → user_id on later events', cta?.user_id === 'u-hash-2' && custom?.user_id === 'u-hash-1', `before ${custom?.user_id}, after ${cta?.user_id}`);

    const stored = await tab.eval(STORED);
    check('nothing stored by the page: cookie, localStorage, sessionStorage, IndexedDB, caches',
      stored.cookie === '' && !stored.local.length && !stored.session.length && !stored.idb.length && !stored.caches.length, JSON.stringify(stored));

    // a real click on a link to another host: the page goes away
    await sleep(600);
    const visible2 = await tab.eval('performance.now()');
    await tab.click('#out');
    rs = await until(s, (r) => named(r, 'outbound').length >= 1 && named(r, 'engage').length >= 2);
    const out = named(rs, 'outbound')[0];
    check('outbound link click', out?.props?.url === `${OTHER_HOST}/elsewhere/page`, `props.url ${out?.props?.url} (query and fragment dropped)`);
    const eng2 = named(rs, 'engage')[1];
    check('engage when the page is left (pagehide → sendBeacon)', eng2 && eng2.path === '/app/reports' && eng2.duration_ms >= 600 && eng2.duration_ms <= visible2 + 1500, `path ${eng2?.path}, duration ${eng2?.duration_ms} ms, scroll ${eng2?.scroll}%`);
    check('the browser did navigate away', (await tab.eval('location.href')).startsWith(`${OTHER_HOST}/elsewhere/page`));
    const vitals = named(rs, 'web_vital').map((r) => `${r.props?.metric}=${r.value}`);
    check('web vitals are reported with the first engage', vitals.some((v) => v.startsWith('LCP=')), vitals.join(' ') || 'none');
    const ids = new Set(rs.map((r) => r.session_id)), visitors = new Set(rs.map((r) => r.visitor_id));
    check('one visitor, one session for the whole visit', ids.size === 1 && visitors.size === 1, `${visitors.size} visitor(s), ${ids.size} session(s), ${rs.length} rows`);

    // the browser's back button: the page may come back from the back/forward cache, scripts and all
    const n = named(rs, 'pageview').length;
    await tab.eval('history.back()');
    await sleep(1200);
    if (await tab.eval('window.__persisted === true')) {
      rs = await until(s, (r) => named(r, 'pageview').length > n);
      const again = named(rs, 'pageview').at(-1);
      check('back/forward cache restore is a new pageview, and identify() survives', named(rs, 'pageview').length === n + 1 && again.path === '/app/reports' && again.user_id === 'u-hash-2', `path ${again?.path}, user_id ${again?.user_id}`);
    } else {
      process.stdout.write('skip  back/forward cache restore: this Chrome reloaded the page instead\n');
    }
    await tab.close();
  }

  // ── 2. data-exclude ──
  {
    const s = site('exclude');
    const tab = await openTab();
    await tab.goto(`${PAGES}/admin/users?site=${s}&exclude=${encodeURIComponent('/admin/*,/internal/*')}`);
    await tab.eval(`featherstat.track('on_excluded_page')`);
    await tab.click('#cta');
    await sleep(900);
    await tab.eval(`history.pushState(null, '', '/app/visible?site=${s}')`);
    await tab.eval(`featherstat.track('on_visible_page')`);
    const rs = await until(s, (r) => named(r, 'on_visible_page').length >= 1);
    await sleep(600);
    const all = await rows(s);
    check('data-exclude: nothing is sent from an excluded path', all.length > 0 && all.every((r) => r.path === '/app/visible') && !named(all, 'on_excluded_page').length && !named(all, 'cta_click').length && !named(all, 'engage').length,
      `rows: ${all.map((r) => `${r.name} ${r.path}`).join(', ') || 'none'}`);
    check('data-exclude: sending resumes on other paths', named(rs, 'pageview').length === 1 && named(rs, 'on_visible_page').length === 1);

    // back and forward buttons
    await tab.eval(`history.pushState(null, '', '/app/second?site=${s}')`);
    await sleep(300);
    await tab.eval(`history.back()`);
    const back = await until(s, (r) => named(r, 'pageview').length >= 3);
    check('history.back() (popstate) is a pageview', named(back, 'pageview').map((r) => r.path).join(' ') === '/app/visible /app/second /app/visible', named(back, 'pageview').map((r) => r.path).join(' '));

    // the tab goes to the background and comes back
    const other = await openTab();
    await cdp('Target.activateTarget', { targetId: other.targetId });
    await sleep(500);
    if ((await tab.eval('document.visibilityState')) === 'hidden') {
      const hidden = await until(s, (r) => named(r, 'engage').filter((e) => e.path === '/app/visible').length >= 2);
      const n = named(hidden, 'engage').length;
      await sleep(1500);
      await cdp('Target.activateTarget', { targetId: tab.targetId });
      await sleep(800);
      await cdp('Target.activateTarget', { targetId: other.targetId });
      const again = await until(s, (r) => named(r, 'engage').length > n);
      const last = named(again, 'engage').at(-1);
      check('engage when the tab is hidden (visibilitychange)', n >= 1 && named(hidden, 'engage').at(-1).path === '/app/visible');
      check('time in a hidden tab is not counted', named(again, 'engage').length === n + 1 && last.duration_ms >= 500 && last.duration_ms < 1400, `hidden 1.5 s, then visible 0.8 s: engage of ${last?.duration_ms} ms`);
    } else {
      process.stdout.write('skip  engage when the tab is hidden: this Chrome does not hide a background tab in headless mode\n');
    }
    await other.close();
    await tab.close();
  }

  // ── 3. window.featherstatDisabled ──
  {
    const s = site('disabled');
    const tab = await openTab();
    await tab.goto(`${PAGES}/app/home?site=${s}&disabled=1`);
    await tab.eval(`featherstat.track('while_disabled'); history.pushState(null, '', '/app/second?site=${s}')`);
    await tab.click('#cta');
    await sleep(1200);
    const none = await rows(s);
    check('featherstatDisabled: nothing is sent', none.length === 0, `${none.length} rows`);
    await tab.eval(`window.featherstatDisabled = false; featherstat.track('after_enable')`);
    const rs = await until(s, (r) => r.length >= 1);
    check('featherstatDisabled: cleared, sending resumes', rs.length === 1 && rs[0].name === 'after_enable', rs.map((r) => r.name).join(', '));
    await tab.close();
  }

  // ── 4. navigator.webdriver (the production rule, switched back on) ──
  {
    const s = site('webdriver');
    const tab = await openTab({ webdriver: true });
    await tab.goto(`${PAGES}/app/home?site=${s}`);
    const flag = await tab.eval('navigator.webdriver');
    await tab.eval(`featherstat.track('from_automation')`);
    await tab.click('#cta');
    await sleep(1500);
    const rs = await rows(s);
    check('navigator.webdriver true: nothing is sent', flag === true && rs.length === 0, `navigator.webdriver=${flag}, ${rs.length} rows`);
    await tab.close();
  }

  // ── 5. the retry path: the server goes away and comes back ──
  {
    const s = site('retry');
    const tab = await openTab();
    await tab.goto(`${PAGES}/app/home?site=${s}`);
    await until(s, (r) => named(r, 'pageview').length >= 1);
    await stopServer();
    const firedAt = Date.now();
    await tab.eval(`featherstat.track('offline_1', { n: 1 }); featherstat.track('offline_2', { n: 2 }, 7)`);
    await sleep(3000);            // the first retry (after 2 s) fails too
    await tab.eval(`featherstat.track('offline_3')`);
    const thirdAt = Date.now();
    await startServer();
    const upAt = Date.now();
    let rs = await until(s, (r) => ['offline_1', 'offline_2', 'offline_3'].every((n) => named(r, n).length >= 1), 20000);
    const arrivedAfter = Date.now() - firedAt;
    await sleep(5000);            // anything sent twice would have landed by now
    rs = await rows(s);
    const counts = ['offline_1', 'offline_2', 'offline_3'].map((n) => named(rs, n).length);
    check('retry: events fired while the server was down arrive once it is back', counts.every((c) => c >= 1), `arrived ${(arrivedAfter / 1000).toFixed(1)} s after they were fired; server was down for ${((upAt - firedAt) / 1000).toFixed(1)} s`);
    check('retry: each arrives exactly once', counts.every((c) => c === 1) && named(rs, 'pageview').length === 1, `counts ${counts.join('/')}, pageviews ${named(rs, 'pageview').length}`);
    const o1 = named(rs, 'offline_1')[0], o2 = named(rs, 'offline_2')[0], o3 = named(rs, 'offline_3')[0];
    const off = (r, at) => (r ? r.ts - at : NaN);
    check('retry: events keep roughly their original time', [off(o1, firedAt), off(o2, firedAt), off(o3, thirdAt)].every((d) => Math.abs(d) < 1500) && o1.ts < upAt - 1000,
      `stored ${off(o1, firedAt)} / ${off(o2, firedAt)} / ${off(o3, thirdAt)} ms from when they were fired`);
    check('retry: props and value survive', o2?.props?.n === 2 && o2?.value === 7, `props ${JSON.stringify(o2?.props)} value ${o2?.value}`);
    const stored = await tab.eval(STORED);
    check('nothing stored after retries either', stored.cookie === '' && !stored.local.length && !stored.session.length && !stored.idb.length, JSON.stringify(stored));
    await tab.close();
  }

  // ── 6. the whole browser profile: no cookie anywhere, for any origin ──
  {
    const { cookies } = await cdp('Storage.getCookies');
    check('no cookie in the browser profile for any origin (pages or server)', cookies.length === 0, cookies.map((c) => `${c.domain}:${c.name}`).join(', ') || 'none');
    // a document of each origin involved, to look at that origin's storage from inside
    for (const [what, url] of [['the pages', `${PAGES}/elsewhere/a`], ['the Featherstat server', `${API}/t.js`], ['the linked site', `${OTHER_HOST}/elsewhere/b`]]) {
      const tab = await openTab();
      await tab.send('Page.navigate', { url });
      await sleep(400);
      const stored = await tab.eval(STORED);
      check(`nothing stored for the origin of ${what}`, stored.cookie === '' && !stored.local.length && !stored.session.length && !stored.idb.length && !stored.caches.length, `${new URL(url).origin} ${JSON.stringify(stored)}`);
      await tab.close();
    }
  }
}

async function cleanup() {
  try { ws?.close(); } catch { /* closing anyway */ }
  for (const c of children) if (c.exitCode === null && c.signalCode === null) c.kill(c === chrome ? 'SIGKILL' : 'SIGTERM');
  await Promise.race([Promise.all(children.map((c) => (c.exitCode === null && c.signalCode === null ? new Promise((r) => c.on('exit', r)) : 0))), sleep(8000)]);
  pages.close();
  pages.closeAllConnections?.();
  if (profile) try { rmSync(profile, { recursive: true, force: true, maxRetries: 3 }); } catch { /* a temp dir */ }
  if (process.env.FS_KEEP) process.stdout.write(`\n--- server log ---\n${serverLog}\n`);
  else for (const p of [DB, `${DB}.wal`, `${DB}.journal`]) rmSync(p, { recursive: true, force: true });
}

let crashed = null;
try { await main(); } catch (e) { crashed = e; }
await cleanup();
const failed = results.filter((r) => !r.ok);
process.stdout.write(`\n${results.length - failed.length} passed, ${failed.length} failed${crashed ? ', and the run stopped early' : ''}\n`);
if (crashed) process.stdout.write(`${crashed.stack || crashed}\n${serverLog.split('\n').slice(-15).join('\n')}\n`);
process.exit(failed.length || crashed ? 1 : 0);
