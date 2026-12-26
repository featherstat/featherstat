// node --test test/   — runs the built dist/t.js (or the source with
// FS_SRC=1) against a hand-rolled fake window/document/navigator. No jsdom.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import vm from 'node:vm';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const file = process.env.FS_SRC ? '../src/featherstat.js' : '../dist/t.js';
const code = readFileSync(join(here, file), 'utf8');

class Target {
  constructor() { this.listeners = {}; }
  addEventListener(n, f) { (this.listeners[n] ||= []).push(f); }
  fire(n, e = {}) { (this.listeners[n] || []).forEach((f) => f({ type: n, ...e })); }
}

function el(tag, attrs = {}, parent = null) {
  const list = Object.entries(attrs).map(([name, value]) => ({ name, value }));
  const node = {
    tagName: tag.toUpperCase(), parent, attributes: list,
    getAttribute: (k) => (k in attrs ? attrs[k] : null),
    hasAttribute: (k) => k in attrs,
    closest(sel) {
      const want = sel.split(',').map((s) => /^(\w*)\[([\w-]+)\]$/.exec(s.trim()));
      for (let n = node; n; n = n.parent) {
        if (want.some((m) => m && (!m[1] || m[1].toUpperCase() === n.tagName) && n.hasAttribute(m[2]))) return n;
      }
      return null;
    },
  };
  return node;
}

/** A fake browser: `boot({attrs, url, ...})` loads the tracker and returns handles. */
function boot({ attrs = { 'data-site': 'acme' }, url = 'https://acme.com/', referrer = '', webdriver = false,
  queue = null, prerendering = false, beacon = true, disabled = false, observers = true } = {}) {
  const sent = [];
  let clock = 1000;
  const timers = [];
  // what the network does to a fetch: 'ok' (202), 'down' (rejects) or an HTTP status
  const net = { mode: 'ok', beaconOk: true };
  const win = new Target();
  const doc = new Target();
  const location = new URL(url);
  const setUrl = (u) => { location.href = new URL(u, location.href).href; };
  const perfObservers = {};
  class PerformanceObserver {
    static supportedEntryTypes = ['largest-contentful-paint', 'layout-shift', 'event'];
    constructor(cb) { this.cb = cb; }
    observe(o) { perfObservers[o.type] = (entries) => this.cb({ getEntries: () => entries }); }
  }
  Object.assign(doc, {
    currentScript: { src: 'https://stats.example.com/t.js', getAttribute: (k) => (k in attrs ? attrs[k] : null) },
    querySelector: () => null,
    referrer, visibilityState: 'visible', prerendering,
    baseURI: location.href,
    documentElement: { scrollHeight: 2000 }, body: { scrollHeight: 2000 },
  });
  Object.assign(win, {
    document: doc, location,
    navigator: {
      webdriver, language: 'en-IN',
      sendBeacon: beacon ? (u, body) => {
        if (!net.beaconOk) return false;
        sent.push({ via: 'beacon', url: u, body: JSON.parse(body), raw: body });
        return true;
      } : undefined,
    },
    history: {
      pushState(s, t, u) { if (u != null) setUrl(u); },
      replaceState(s, t, u) { if (u != null) setUrl(u); },
    },
    fetch: (u, init) => {
      sent.push({ via: 'fetch', url: u, init, body: JSON.parse(init.body), raw: init.body, net: net.mode });
      if (net.mode === 'down') return Promise.reject(new TypeError('Failed to fetch'));
      return Promise.resolve({ status: net.mode === 'ok' ? 202 : net.mode });
    },
    innerWidth: 390, innerHeight: 800, scrollY: 0,
    PerformanceObserver: observers ? PerformanceObserver : undefined,
    featherstatDisabled: disabled || undefined,
  });
  if (queue) {
    const stub = function () { (stub.q = stub.q || []).push(arguments); };
    queue(stub);
    win.featherstat = stub;
  }
  const ctx = vm.createContext({
    window: win, document: doc, URL, Intl, JSON, Math, Object, RegExp, String, isFinite,
    performance: { now: () => clock },
    Date: { now: () => 1_700_000_000_000 + clock },
    setTimeout: (fn, ms) => timers.push({ fn, at: clock + ms }),
  });
  vm.runInContext(code, ctx);
  return {
    win, doc, sent, setUrl, perfObservers, net, timers,
    fs: win.featherstat,
    tick: (ms) => { clock += ms; },
    // let fetch answers land, then move the clock and run the timers that came due, in turn
    async settle(ms = 0) {
      const end = clock + ms;
      for (;;) {
        for (let i = 0; i < 5; i++) await Promise.resolve();
        const due = timers.filter((t) => t.at <= end).sort((a, b) => a.at - b.at)[0];
        if (!due) break;
        timers.splice(timers.indexOf(due), 1);
        clock = Math.max(clock, due.at);
        due.fn();
      }
      clock = end;
    },
    names: () => sent.map((s) => s.body.n),
    hide() { doc.visibilityState = 'hidden'; doc.fire('visibilitychange'); },
    show() { doc.visibilityState = 'visible'; doc.fire('visibilitychange'); },
  };
}

test('pageview on load: to the script origin, text body, contract fields', () => {
  const b = boot({ url: 'https://acme.com/listing/abc?utm_source=x#photos', referrer: 'https://google.com/' });
  assert.equal(b.sent.length, 1);
  const s = b.sent[0];
  assert.equal(s.via, 'fetch'); // a visible page uses fetch: its answer says whether to retry
  assert.equal(s.url, 'https://stats.example.com/e');
  assert.equal(typeof s.raw, 'string'); // a string body is sent as text/plain
  const { i, ...rest } = s.body;
  assert.match(i, /^[0-9a-z]{6,}$/); // names the beacon; a retry carries the same one
  assert.deepEqual(rest, {
    s: 'acme', n: 'pageview', u: 'https://acme.com/listing/abc?utm_source=x', r: 'https://google.com/',
    t: Intl.DateTimeFormat().resolvedOptions().timeZone, l: 'en-IN', w: 390,
  });
});

test('data-api overrides the endpoint; a same-host referrer is dropped', () => {
  const b = boot({ attrs: { 'data-site': 'p', 'data-api': 'https://fs.acme.com/' }, referrer: 'https://acme.com/x' });
  assert.equal(b.sent[0].url, 'https://fs.acme.com/e');
  assert.equal('r' in b.sent[0].body, false);
});

test('transport: fetch keepalive while visible, sendBeacon once the page is hidden or leaving', () => {
  const b = boot();
  assert.equal(b.sent[0].via, 'fetch');
  assert.equal(b.sent[0].init.keepalive, true);
  assert.equal(b.sent[0].init.method, 'POST');
  assert.equal(b.sent[0].init.headers['Content-Type'], 'text/plain');
  assert.equal(b.sent[0].init.credentials, 'omit');
  b.tick(1500);
  b.hide();
  assert.deepEqual(b.sent.slice(1).map((s) => [s.body.n, s.via]), [['engage', 'beacon'], ['web_vital', 'beacon']]);
  b.fs.track('in_background');
  assert.equal(b.sent.at(-1).via, 'beacon');
  b.show();
  b.fs.track('back');
  assert.equal(b.sent.at(-1).via, 'fetch');
  b.tick(10);
  b.win.fire('pagehide'); // some browsers fire only this on unload
  assert.deepEqual([b.sent.at(-1).body.n, b.sent.at(-1).via], ['engage', 'beacon']);
  b.win.fire('pageshow', { persisted: false });
  b.fs.track('again');
  assert.equal(b.sent.at(-1).via, 'fetch');

  // no sendBeacon at all, or one that refuses: fetch keepalive
  const old = boot({ beacon: false });
  old.tick(5); old.hide();
  assert.deepEqual(old.sent.map((s) => [s.body.n, s.via]), [['pageview', 'fetch'], ['engage', 'fetch'], ['web_vital', 'fetch']]);
  const full = boot();
  full.net.beaconOk = false;
  full.tick(5); full.hide();
  assert.deepEqual(full.sent.map((s) => [s.body.n, s.via]), [['pageview', 'fetch'], ['engage', 'fetch'], ['web_vital', 'fetch']]);
});

test('retry: a beacon the server did not take is kept in memory and sent again, with its age', async () => {
  const b = boot();
  await b.settle();
  b.net.mode = 'down';
  b.fs.track('save', { id: 7 });
  const first = b.sent.at(-1).body;
  assert.equal('a' in first, false);
  await b.settle(1999);
  assert.equal(b.sent.length, 2); // nothing yet: the first retry comes after 2 s
  await b.settle(1);
  assert.equal(b.sent.length, 3);
  assert.deepEqual(b.sent[2].body, { ...first, a: 2000 }); // same beacon, same id, 2 s old
  // still down: 4 s, then 8 s later
  await b.settle(3999);
  assert.equal(b.sent.length, 3);
  await b.settle(1);
  assert.equal(b.sent.at(-1).body.a, 6000);
  b.net.mode = 'ok';
  await b.settle(8000);
  assert.equal(b.sent.length, 5);
  assert.deepEqual(b.sent[4].body, { ...first, a: 14000 });
  // delivered: nothing more is sent, and the next failure starts again at 2 s
  await b.settle(600000);
  assert.equal(b.sent.length, 5);
  b.net.mode = 503; // a proxy answering for a server that is restarting
  b.fs.track('later');
  await b.settle(2000);
  assert.deepEqual(b.sent.slice(5).map((s) => [s.body.n, s.body.a]), [['later', undefined], ['later', 2000]]);
});

test('retry: a 4xx is final; the wait doubles up to a minute; an hour-old beacon is dropped', async () => {
  const bad = boot();
  bad.net.mode = 400;
  bad.fs.track('x');
  await bad.settle(600000);
  assert.equal(bad.sent.length, 2); // pageview + x, never repeated

  const b = boot();
  await b.settle();
  b.net.mode = 'down';
  b.fs.track('x');
  const at = [];
  let seen = b.sent.length;
  for (let t = 0; t < 3_700_000; t += 1000) {
    await b.settle(1000);
    if (b.sent.length > seen) { at.push(t + 1000); seen = b.sent.length; }
  }
  assert.deepEqual(at.slice(0, 7).map((t, i) => t - (at[i - 1] || 0)), [2000, 4000, 8000, 16000, 32000, 60000, 60000]);
  assert.ok(at.at(-1) <= 3_600_000, 'no attempt after an hour');
  assert.ok(b.sent.at(-1).body.a <= 3_600_000);
});

test('retry: the queue holds 30 beacons, keeps their order, and goes out by sendBeacon when the page leaves', async () => {
  const b = boot();
  await b.settle();
  b.net.mode = 'down';
  for (let i = 0; i < 40; i++) { b.fs.track('e' + i); b.tick(10); }
  await b.settle();
  const n = b.sent.length;
  b.tick(1500);
  b.net.mode = 'ok';
  b.hide(); // leaving: the engage of this page, then what is queued, all by sendBeacon
  const out = b.sent.slice(n);
  assert.equal(out.every((s) => s.via === 'beacon'), true);
  assert.deepEqual(out.map((s) => s.body.n), ['engage', 'web_vital', ...Array.from({ length: 30 }, (_, i) => 'e' + (i + 10))].filter((x) => out.some((s) => s.body.n === x)));
  assert.equal(out.filter((s) => /^e\d+$/.test(s.body.n)).length, 30);
  assert.equal(out.find((s) => s.body.n === 'e10').body.a, 1800); // 30 events × 10 ms + 1.5 s
  await b.settle(600000);
  assert.equal(b.sent.length, n + out.length); // handed over once, not again
});

test('SPA navigation: pushState and popstate count, identical consecutive URLs do not', () => {
  const b = boot();
  b.tick(4000);
  b.win.history.pushState(null, '', '/search');
  b.win.fire('popstate'); // Acme dispatches a synthetic popstate after a push
  assert.deepEqual(b.names(), ['pageview', 'engage', 'web_vital', 'pageview']);
  assert.equal(b.sent[1].body.u, 'https://acme.com/'); // engage belongs to the page left
  assert.equal(b.sent[1].body.d, 4000);
  assert.equal(b.sent[3].body.u, 'https://acme.com/search');
  b.win.history.pushState({ modal: true }, ''); // no URL: same page
  assert.equal(b.sent.length, 4);
});

test('replaceState on the same path is state sync, not a pageview; a new path is', () => {
  const b = boot({ url: 'https://acme.com/search' });
  b.win.history.replaceState(null, '', '/search?bounds=1,2,3,4');
  assert.deepEqual(b.names(), ['pageview']);
  b.fs.track('search', { results: 3 });
  assert.equal(b.sent[1].body.u, 'https://acme.com/search?bounds=1,2,3,4'); // URL stays current
  b.win.history.replaceState(null, '', '/login');
  assert.equal(b.sent.at(-1).body.n, 'pageview');
  assert.equal(b.sent.at(-1).body.u, 'https://acme.com/login');
});

test('hash changes navigate only with data-hash="true"', () => {
  const off = boot();
  off.setUrl('#a'); off.win.fire('hashchange'); off.win.fire('popstate');
  assert.deepEqual(off.names(), ['pageview']);
  const onn = boot({ attrs: { 'data-site': 'p', 'data-hash': 'true' } });
  onn.setUrl('#/map'); onn.win.fire('hashchange');
  assert.equal(onn.sent.at(-1).body.n, 'pageview');
  assert.equal(onn.sent.at(-1).body.u, 'https://acme.com/#/map');
});

test('engage: the clock pauses while hidden, sends deltas and max scroll', () => {
  const b = boot();
  b.tick(3000);
  b.win.scrollY = 600; b.win.fire('scroll');
  b.win.scrollY = 100; b.win.fire('scroll');
  b.hide();
  const e1 = b.sent.find((s) => s.body.n === 'engage').body;
  assert.equal(e1.d, 3000);
  assert.equal(e1.sc, 70); // (600 + 800) / 2000
  assert.equal('v' in e1, false);
  b.tick(60000); // hidden: not counted
  b.show();
  b.tick(2000);
  b.hide();
  const engages = b.sent.filter((s) => s.body.n === 'engage');
  assert.equal(engages.length, 2);
  assert.equal(engages[1].body.d, 2000);
  b.win.fire('pagehide'); // nothing new to report
  assert.equal(b.sent.filter((s) => s.body.n === 'engage').length, 2);
});

test('web vitals: LCP, CLS (session windows) and INP, once per pageview', () => {
  const b = boot();
  b.perfObservers['largest-contentful-paint']([{ startTime: 812.4 }, { startTime: 1410.6 }]);
  b.perfObservers['layout-shift']([
    { startTime: 100, value: 0.05 }, { startTime: 600, value: 0.04 },
    { startTime: 700, value: 0.5, hadRecentInput: true },
    { startTime: 9000, value: 0.02 },
  ]);
  b.perfObservers.event([
    { interactionId: 1, duration: 48 }, { interactionId: 1, duration: 120 },
    { interactionId: 2, duration: 64 }, { interactionId: 0, duration: 900 },
  ]);
  b.hide(); b.show(); b.tick(10); b.hide();
  const vitals = b.sent.filter((s) => s.body.n === 'web_vital').map((s) => [s.body.p.metric, s.body.v]);
  assert.deepEqual(vitals, [['LCP', 1411], ['CLS', 0.09], ['INP', 120]]);
});

test('no PerformanceObserver: no vitals, everything else works', () => {
  const b = boot({ observers: false });
  b.tick(5); b.hide();
  assert.deepEqual(b.names(), ['pageview', 'engage']);
});

test('clicks: data-fs-event with props, outbound, download', () => {
  const b = boot();
  const btn = el('button', { 'data-fs-event': 'cta', 'data-fs-prop-plan': 'pro', 'data-fs-prop-where': 'hero' });
  b.doc.fire('click', { target: el('span', {}, btn) });
  assert.deepEqual(b.sent.at(-1).body.p, { plan: 'pro', where: 'hero' });
  assert.equal(b.sent.at(-1).body.n, 'cta');

  b.doc.fire('click', { target: el('a', { href: 'https://wa.me/919999999999?text=hi#x' }) });
  assert.equal(b.sent.at(-1).body.n, 'outbound');
  assert.deepEqual(b.sent.at(-1).body.p, { url: 'https://wa.me/919999999999' });

  b.doc.fire('click', { target: el('a', { href: '/files/brochure.PDF?sig=secret' }) });
  assert.equal(b.sent.at(-1).body.n, 'download');
  assert.deepEqual(b.sent.at(-1).body.p, { url: 'https://acme.com/files/brochure.PDF' });

  const n = b.sent.length;
  b.doc.fire('click', { target: el('a', { href: '/search' }) });           // internal
  b.doc.fire('click', { target: el('a', { href: 'mailto:hello@x.com' }) }); // not http
  b.doc.fire('auxclick', { button: 2, target: el('a', { href: 'https://example.com/' }) }); // right click
  assert.equal(b.sent.length, n);
  b.doc.fire('auxclick', { button: 1, target: el('a', { href: 'https://example.com/' }) }); // middle click
  assert.equal(b.sent.at(-1).body.n, 'outbound');
});

test('js_error: props, capped at 5 per page, cap resets on the next page', () => {
  const b = boot();
  for (let i = 0; i < 8; i++) b.win.fire('error', { message: `boom ${i}`, filename: 'https://acme.com/assets/app.js?v=1', lineno: 42 });
  const errs = b.sent.filter((s) => s.body.n === 'js_error');
  assert.equal(errs.length, 5);
  assert.deepEqual(errs[0].body.p, { message: 'boom 0', source: 'https://acme.com/assets/app.js', line: 42 });
  b.win.history.pushState(null, '', '/next');
  b.win.fire('unhandledrejection', { reason: new Error('nope') });
  assert.deepEqual(b.sent.at(-1).body.p, { message: 'nope', source: '', line: 0 });
});

test('API: track with props and value, identify (memory only), manual page', () => {
  const b = boot();
  b.fs.identify('u-ab12');
  b.fs.track('listing_view', { listing_id: 'x1' }, 7250000);
  assert.deepEqual(b.sent.at(-1).body.p, { listing_id: 'x1' });
  assert.equal(b.sent.at(-1).body.v, 7250000);
  assert.equal(b.sent.at(-1).body.uid, 'u-ab12');
  b.fs('track', 'save'); // the queue call form keeps working after load
  assert.equal(b.sent.at(-1).body.n, 'save');
  b.fs.identify(null);
  b.fs.page('/virtual/step-2');
  assert.equal(b.sent.at(-1).body.n, 'pageview');
  assert.equal(b.sent.at(-1).body.u, 'https://acme.com/virtual/step-2');
  assert.equal('uid' in b.sent.at(-1).body, false);
});

test('pre-load queue is replayed: identify first, then the pageview, then the rest', () => {
  const b = boot({ queue: (f) => { f('track', 'early', { a: 1 }); f('identify', 'u-1'); } });
  assert.deepEqual(b.names(), ['pageview', 'early']);
  assert.equal(b.sent[0].body.uid, 'u-1');
  assert.deepEqual(b.sent[1].body.p, { a: 1 });
});

test('a queued page call is the first pageview; the automatic one follows only if the URL moved on', () => {
  // The app rewrote / to /search before the tracker loaded; the stub had recorded the landing URL.
  const moved = boot({ url: 'https://acme.com/search', queue: (f) => { f('page', 'https://acme.com/?utm_source=whatsapp'); f('track', 'early'); } });
  assert.deepEqual(moved.sent.map((s) => [s.body.n, s.body.u]).filter((x) => x[0] !== 'engage' && x[0] !== 'web_vital'), [
    ['pageview', 'https://acme.com/?utm_source=whatsapp'], ['early', 'https://acme.com/?utm_source=whatsapp'], ['pageview', 'https://acme.com/search'],
  ]);
  const same = boot({ url: 'https://acme.com/listing/x?via=share', queue: (f) => { f('page', 'https://acme.com/listing/x?via=share'); } });
  assert.deepEqual(same.names(), ['pageview']);
});

test('data-auto="false": no automatic pageviews, manual calls still work', () => {
  const b = boot({ attrs: { 'data-site': 'p', 'data-auto': 'false' } });
  b.win.history.pushState(null, '', '/x');
  b.win.fire('popstate');
  assert.equal(b.sent.length, 0);
  b.fs.page();
  assert.equal(b.sent[0].body.u, 'https://acme.com/x');
});

test('data-exclude: nothing is sent from excluded paths', () => {
  const b = boot({ attrs: { 'data-site': 'p', 'data-exclude': '/admin/*, /internal/*' }, url: 'https://acme.com/admin/users' });
  b.fs.track('x');
  assert.equal(b.sent.length, 0);
  b.win.history.pushState(null, '', '/search');
  assert.deepEqual(b.names(), ['pageview']);
  b.win.history.pushState(null, '', '/internal/a/b');
  assert.deepEqual(b.names(), ['pageview', 'engage', 'web_vital'].slice(0, b.sent.length));
  assert.equal(b.sent.some((s) => s.body.u.includes('/internal/')), false);
});

test('skipped: webdriver, the opt-out flag, and prerendering until activation', () => {
  assert.equal(boot({ webdriver: true }).sent.length, 0);
  const off = boot({ disabled: true });
  off.fs.track('x');
  assert.equal(off.sent.length, 0);
  off.win.featherstatDisabled = false; // the flag is read on every send
  off.fs.track('y');
  assert.equal(off.sent.length, 1);

  const pre = boot({ prerendering: true });
  assert.equal(pre.sent.length, 0);
  pre.doc.fire('prerenderingchange');
  assert.deepEqual(pre.names(), ['pageview']);
});

test('nothing is stored in the browser', () => {
  for (const word of ['.cookie', 'localStorage', 'sessionStorage', 'indexedDB', 'caches', 'serviceWorker']) {
    assert.equal(code.includes(word), false, `${word} must not appear in the tracker`);
  }
});
