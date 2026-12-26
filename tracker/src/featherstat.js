/*!
 * Featherstat browser tracker. Cookieless: no cookies, no web storage, no
 * fingerprinting. The server derives the visitor from IP + User-Agent + a
 * salt that rotates daily. Beacons the server did not take are retried from
 * memory. Behaviour is documented in tracker/README.md.
 */
(function (w, d) {
  var prev = w.featherstat;
  if (prev && prev.track) return; // the script was included twice

  var nav = w.navigator;
  var loc = w.location;
  var hist = w.history;
  var me = d.currentScript || d.querySelector('script[data-site]');
  var opt = function (k) { return me ? me.getAttribute('data-' + k) : null; };
  var on = function (t, n, f, o) { t.addEventListener(n, f, o); };
  var now = function () { return performance.now(); };

  var site = opt('site') || undefined;
  var endpoint = (opt('api') || (me && me.src ? new URL(me.src, loc.href).origin : loc.origin))
    .replace(/\/e?$/, '') + '/e';
  // the site's public, write-only ingest key: it tells the server which organization
  // and site these beacons belong to (a beacon cannot carry an Authorization header)
  var key = opt('key');
  if (key) endpoint += '?k=' + encodeURIComponent(key);
  var auto = opt('auto') != 'false';
  var hashMode = opt('hash') == 'true';
  var excluded = (opt('exclude') || '').split(',').map(function (p) {
    p = p.trim();
    return p && new RegExp('^' + p.replace(/[.+?^${}()|[\]\\]/g, '\\$&').replace(/\*/g, '.*') + '$');
  }).filter(Boolean);
  var FILES = /\.(pdf|docx?|xlsx?|pptx?|csv|txt|rtf|zip|rar|7z|gz|tar|dmg|exe|msi|apk|pkg|mp[34]|mov|avi|wav|mkv|kmz|kml|gpx|ics)$/i;

  var uid;       // hashed account id, memory only
  var cur;       // URL of the page being measured (what `u` carries)
  var seen;      // last URL the automatic detection handled
  var visT = 0;  // start of the current visible stretch, 0 while hidden
  var top = 0;   // deepest scrollY on this page
  var depth = 0; // deepest scroll % on this page
  var sentDepth = 0;
  var errs = 0;
  var vitalsSent = 0;
  var firstHidden = d.visibilityState == 'hidden' ? 0 : 1 / 0;
  var lcp = 0, cls = 0, clsOn, sv = 0, sf = 0, sl = 0, inter = {};
  var ref = d.referrer, tz;
  var Q = [];    // beacons that did not get through, oldest first: [body, made at]
  var timer, wait = 0;
  var bye;       // the page is hidden or going away

  try { tz = Intl.DateTimeFormat().resolvedOptions().timeZone; } catch (e) {}
  try { if (new URL(ref).host == loc.host) ref = ''; } catch (e) { ref = ''; }

  // The fragment is part of the page only in hash mode.
  var clean = function (u) { return hashMode ? u : u.split('#')[0]; };
  var pathOf = function (u) { return new URL(u).pathname; };

  function send(n, p, v, x) {
    var u = cur || clean(loc.href), b, k;
    if (w.featherstatDisabled === true || nav.webdriver) return;
    if (excluded.some(function (r) { return r.test(pathOf(u)); })) return;
    // `i` names this beacon, so the server stores it once however often it is retried.
    b = { i: Math.random().toString(36).slice(2), s: site, n: n, u: u, r: ref || undefined, t: tz, l: nav.language, w: w.innerWidth, uid: uid };
    if (typeof v == 'number' && isFinite(v)) b.v = v;
    if (p && typeof p == 'object') b.p = p;
    for (k in x) b[k] = x[k];
    ship([b, Date.now()]);
  }

  // One attempt at one beacon. While the page is visible it goes by fetch, whose answer
  // says whether to try again: a network failure or a 5xx puts it in the queue (memory
  // only, 30 at most), retried after 2 s, 4 s … up to a minute apart. `a` tells the
  // server how old the beacon is, so the event keeps its time. A hidden or closing page
  // uses sendBeacon, which outlives the page.
  function ship(e) {
    var a = Date.now() - e[1], s;
    if (a > 36e5) return; // an hour: the server would not believe it any more
    if (a > 999) e[0].a = a;
    // A string body goes out as text/plain: a "simple" request, no preflight.
    s = JSON.stringify(e[0]);
    try { if ((bye || !w.fetch) && nav.sendBeacon(endpoint, s)) return; } catch (x) {}
    if (w.fetch) w.fetch(endpoint, {
      method: 'POST', body: s, keepalive: true, credentials: 'omit',
      headers: { 'Content-Type': 'text/plain' }
    }).then(function (r) {
      if (r.status > 499) throw 0;
      wait = 0;
    }).catch(function () {
      if (Q.push(e) > 30) Q.shift();
      timer = timer || setTimeout(drain, wait = Math.min(wait * 2 || 2e3, 6e4));
    });
  }

  function drain() {
    timer = 0;
    Q.splice(0).forEach(ship);
  }

  // The page is being hidden, maybe for good: measure, then hand everything to sendBeacon.
  function leave() {
    bye = 1;
    flush();
    visT = 0;
    drain();
  }

  // Ends a measuring stretch of the current page: `engage` with the visible
  // time since the last one and the deepest scroll so far, then (once per
  // pageview) the web vitals.
  function flush() {
    var t = now(), dt, h, a;
    if (!cur) return;
    h = Math.max(d.documentElement.scrollHeight, d.body ? d.body.scrollHeight : 0);
    depth = Math.max(depth, Math.min(100, Math.round((top + w.innerHeight) / h * 100)) || 0);
    dt = visT ? Math.round(t - visT) : 0;
    if (visT) visT = t;
    if (dt > 0 || depth > sentDepth) {
      sentDepth = depth;
      send('engage', 0, 0 / 0, { d: dt, sc: depth });
    }
    if (!vitalsSent) {
      vitalsSent = 1;
      if (lcp) send('web_vital', { metric: 'LCP' }, Math.round(lcp));
      lcp = 0; // a hard load has one LCP; later SPA pages have none
      if (clsOn) send('web_vital', { metric: 'CLS' }, Math.round(cls * 1e4) / 1e4);
      a = Object.keys(inter).map(function (k) { return inter[k]; }).sort(function (x, y) { return y - x; });
      // p98 of interactions: the worst, skipping one per 50.
      if (a.length) send('web_vital', { metric: 'INP' }, a[Math.min(a.length - 1, Math.floor(a.length / 50))]);
    }
  }

  function page(u, manual) {
    u = clean(u ? new URL(u, loc.href).href : loc.href);
    if (!manual && u == seen) return; // identical consecutive URL
    flush();
    seen = cur = u;
    visT = d.visibilityState == 'hidden' ? 0 : now();
    top = depth = sentDepth = errs = vitalsSent = cls = sv = 0;
    inter = {};
    send('pageview');
  }

  function navigated(replaced) {
    var u = clean(loc.href);
    // replaceState on the same path is state sync (map viewport, filters in
    // the query string), not a navigation: keep the URL current, count nothing.
    if (replaced && cur && pathOf(u) == pathOf(cur)) { seen = cur = u; return; }
    page();
  }

  function click(e) {
    var t = e.target, c, a, u, p = {}, i = 0, at;
    if (!t || !t.closest || (e.type == 'auxclick' && e.button != 1)) return;
    if ((c = t.closest('[data-fs-event]'))) {
      for (; (at = c.attributes[i++]);) if (!at.name.indexOf('data-fs-prop-')) p[at.name.slice(13)] = at.value;
      send(c.getAttribute('data-fs-event'), p);
    }
    if ((a = t.closest('a[href],area[href]'))) {
      try {
        u = new URL(a.getAttribute('href'), d.baseURI);
        if (/^http/.test(u.protocol)) {
          // Query and fragment are dropped: they can carry tokens (presigned links).
          p = { url: u.origin + u.pathname };
          if (a.hasAttribute('download') || FILES.test(u.pathname)) send('download', p);
          else if (u.host != loc.host) send('outbound', p);
        }
      } catch (x) {}
    }
  }

  function failed(m, s, l) {
    if (m && errs++ < 5) send('js_error', { message: String(m).slice(0, 300), source: String(s || '').split('?')[0], line: l || 0 });
  }

  function observe(type, fn, o) {
    try {
      if (w.PerformanceObserver.supportedEntryTypes.indexOf(type) < 0) return;
      new w.PerformanceObserver(function (l) { l.getEntries().forEach(fn); })
        .observe(Object.assign({ type: type, buffered: true }, o));
      return 1;
    } catch (e) {}
  }

  // ---- public API -------------------------------------------------------
  function api() { run(arguments); }
  function run(a) {
    var f = api[a[0]];
    if (typeof f == 'function') f.apply(0, [].slice.call(a, 1));
  }
  api.track = function (n, p, v) { if (n) send(String(n), p, v); };
  api.page = function (u) { page(u, 1); };
  api.identify = function (id) { uid = id ? String(id) : undefined; };
  w.featherstat = api;

  // ---- automatic collection ---------------------------------------------
  if (auto) {
    ['pushState', 'replaceState'].forEach(function (m, i) {
      var o = hist[m];
      if (o) hist[m] = function () {
        var r = o.apply(this, arguments);
        navigated(i);
        return r;
      };
    });
    on(w, 'popstate', function () { navigated(); });
    if (hashMode) on(w, 'hashchange', function () { navigated(); });
  }
  on(w, 'pageshow', function (e) {
    // Restored from the back/forward cache: a new view of the page.
    bye = 0;
    if (e.persisted) { if (auto) page(0, 1); else visT = now(); }
  });
  on(d, 'visibilitychange', function () {
    if (d.visibilityState == 'hidden') { firstHidden = Math.min(firstHidden, now()); leave(); }
    else { bye = 0; if (!visT) visT = now(); }
  });
  on(w, 'pagehide', leave);
  on(w, 'scroll', function () { top = Math.max(top, w.scrollY); }, { passive: true });
  on(d, 'click', click, true);
  on(d, 'auxclick', click, true);
  on(w, 'error', function (e) { failed(e.message, e.filename, e.lineno); });
  on(w, 'unhandledrejection', function (e) { failed((e.reason && e.reason.message) || e.reason); });

  observe('largest-contentful-paint', function (e) { if (e.startTime < firstHidden) lcp = e.startTime; });
  clsOn = observe('layout-shift', function (e) {
    if (e.hadRecentInput) return;
    // Session windows: shifts under 1 s apart, a window at most 5 s long.
    if (e.startTime - sl < 1000 && e.startTime - sf < 5000) sv += e.value;
    else { sv = e.value; sf = e.startTime; }
    sl = e.startTime;
    if (sv > cls) cls = sv;
  });
  observe('event', function (e) {
    if (e.interactionId) inter[e.interactionId] = Math.max(inter[e.interactionId] || 0, e.duration);
  }, { durationThreshold: 40 });

  // ---- start: identify first, then the first pageview, then the queue ----
  // A queued `page` call means the page recorded its own landing URL before
  // the app could rewrite it; that call is then the first pageview, and the
  // automatic one follows only if the URL has moved on since.
  var q = (prev && prev.q) || [];
  var early = q.some(function (a) { return a[0] == 'page'; });
  function start() {
    if (auto && !early) page();
    q.forEach(function (a) { if (a[0] != 'identify') run(a); });
    if (auto && early) page();
  }
  q.forEach(function (a) { if (a[0] == 'identify') run(a); });
  if (d.prerendering) on(d, 'prerenderingchange', start, { once: true });
  else start();
})(window, document);
