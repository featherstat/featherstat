# Featherstat tracker

`src/featherstat.js` is the source; `dist/t.js` is the minified build, committed,
and embedded by the server (`include_str!`) to be served at `GET /t.js`.

```bash
npm run build     # node build.mjs: local esbuild if installed, else npx esbuild@0.24.2
npm test          # node --test, against dist/t.js (FS_SRC=1 tests the source)
npm run test:browser   # the built tracker in headless Chrome against a real server
```

`npm test` runs the tracker against a hand-made fake DOM: fast, and it can
simulate what a browser cannot be asked to do on demand. `npm run test:browser`
(`test/browser.test.mjs`, Node 22, no dependencies) starts a Featherstat server
(`target/release/featherstat`, or `FS_BIN`) on port 7731, serves real pages from
another origin, drives Chrome over the DevTools protocol and checks the rows that
land in the database: pageviews, SPA navigation, `track`, `data-fs-event`,
outbound links, `engage`, `identify`, `data-exclude`, `featherstatDisabled`, the
queue stub, the retry path across a server restart, the back/forward cache, and
that no cookie or stored state exists afterwards. Chrome is started with
`--disable-blink-features=AutomationControlled`, which leaves
`navigator.webdriver` false, so the shipped code runs unmodified.

Manual test page: serve this folder and open `test.html?api=http://localhost:7700`.

## Install

```html
<script>window.featherstat=window.featherstat||function(){(featherstat.q=featherstat.q||[]).push(arguments)}</script>
<script defer src="https://HOST/t.js" data-site="my-site" data-key="fs_ingest_…"></script>
```

The first line is optional. With it, `featherstat('track', …)`, `featherstat('page', …)`
and `featherstat('identify', …)` may be called before the script has loaded; the
calls are replayed. After load both forms work: `featherstat('track', 'save')`
and `featherstat.track('save')`.

| attribute | |
| --- | --- |
| `data-site` | `s` on every beacon. Omitted → no `s` is sent. |
| `data-key` | The source's ingest key (the Projects page → the website source): a public, write-only key that decides which project and source the beacons are stored under. Sent as `?k=` on the beacon URL. Required unless the server runs with `--demo`. |
| `data-api` | Base URL of the Featherstat server (`https://stats.example.com`, or a same-site path such as `/fs`; a trailing `/` or `/e` is accepted). Beacons go to `<base>/e`. Default: the origin the script was loaded from. |
| `data-auto="false"` | No automatic pageviews, and `history` is left unpatched. Call `featherstat.page()` yourself. Everything else stays automatic. |
| `data-hash="true"` | The fragment is part of the page: `hashchange` is a navigation and `u` keeps the `#…`. |
| `data-exclude="/admin/*,/internal/*"` | Comma-separated path globs (`*` = anything, `/` included), matched against the whole pathname. Nothing at all is sent while the page's path matches, manual calls included. `/admin/*` does not match `/admin`. |

## API

```js
featherstat.track(name, props?, value?)   // custom event; value is numeric
featherstat.page(url?)                    // a pageview by hand; never de-duplicated
featherstat.identify(hashedUserId | null) // sent as uid from now on; memory only
```

Replay order at load: queued `identify` calls first, then the automatic first
pageview, then the rest of the queue in order. If the queue holds a `page`
call, that call is the first pageview instead, and the automatic one follows
only when the URL has changed since. This is for pages that load the tracker
late while the app rewrites the landing URL early: put
`featherstat('page', location.href)` in the inline stub and the landing URL,
with its `utm_*`, is what gets counted.

`identify` keeps the id in a variable. It is gone on the next full page load, so
call it on every boot once the signed-in user is known. Pass a hash, never an
email, a phone number or a raw account id.

## What is sent, and when

Every beacon is `POST {api}/e` with a JSON string body (so the browser sends
`text/plain` and makes no CORS preflight). While the page is visible it goes
through `fetch(…, {keepalive: true, credentials: 'omit'})`, whose answer tells
the tracker whether the server took it. Once the page is hidden or unloading
(`visibilitychange` → hidden, `pagehide`) it goes through
`navigator.sendBeacon`, which outlives the page; `fetch` is the fallback when
`sendBeacon` is missing or refuses, and `sendBeacon` when `fetch` is missing.
Fields: `i`, `s`, `n`, `u`, `r`, `t`, `l`, `w`, and `uid`, `v`, `d`, `sc`, `p`,
`a` where they apply (docs/API.md §9).

### When the server is not there

A beacon that fails on the network, or is answered `5xx` (a server restarting
behind its proxy, a full disk), is kept and sent again: after 2 s, then 4 s,
8 s … at most a minute apart, until it gets through. Up to 30 beacons wait,
the oldest giving way to newer ones; one that is an hour old is dropped.

- The queue is a JavaScript array. It is gone when the page is: nothing is
  written to cookies, web storage or IndexedDB, here as everywhere else.
- A retried beacon carries `a`, its age in milliseconds, and the server stores
  the event at the time it happened, not the time it arrived.
- Every beacon carries `i`, a random id made for that one beacon and used for
  nothing else. The server stores a given `i` once, so a beacon that did arrive
  but whose answer was lost is not counted twice when it is sent again.
- When the page is hidden or closed while beacons are waiting, they are handed
  to `sendBeacon` with everything else. That is the last attempt the page can
  make; if the server is still away, they are lost.
- A `4xx` answer is final. Beacons sent by `sendBeacon` cannot be observed, so
  they are never retried.

| event | when | carries |
| --- | --- | --- |
| `pageview` | On load. On `history.pushState`, `popstate` (and `hashchange` in hash mode) when the URL differs from the last one counted. On `history.replaceState` only when the **path** changes. On a back/forward-cache restore. | |
| `engage` | When the page is hidden (`visibilitychange`, `pagehide`) and just before the next pageview. | `d` = visible milliseconds since the previous `engage` of the same pageview, `sc` = deepest scroll so far, 0–100 |
| `web_vital` | Once per pageview, with the first `engage`. | `v` = value, `p.metric` = `LCP` (ms), `CLS` (unitless), `INP` (ms) |
| `outbound` | Click or middle-click on a link to another host. | `p.url` |
| `download` | Click or middle-click on a link with a `download` attribute or a file extension (pdf, doc(x), xls(x), ppt(x), csv, txt, rtf, zip, rar, 7z, gz, tar, dmg, exe, msi, apk, pkg, mp3, mp4, mov, avi, wav, mkv, kml, kmz, gpx, ics). | `p.url` |
| *custom* | Click inside an element with `data-fs-event="name"`. | `p` = its `data-fs-prop-*` attributes (strings) |
| `js_error` | `window` `error` and `unhandledrejection`. At most 5 per pageview. | `p.message` (300 chars), `p.source` (no query), `p.line` |

Behaviours worth knowing:

- **`u` is the page being measured.** An `engage` or `web_vital` sent while
  navigating carries the URL of the page being left. The fragment is stripped
  unless `data-hash="true"`. The query string is kept (the server reads
  `utm_*` from it).
- **`replaceState` on the same path is not a pageview.** Apps write map
  viewports and filters into the query string that way, many times a minute.
  The new URL is still what later events on that page report. `pushState` to a
  URL that differs only in its query **is** a pageview.
- **`engage.d` is a delta.** A page hidden and shown three times sends three
  `engage` events whose `d` add up to the visible time. Time in a hidden tab
  is never counted. An `engage` with nothing new (0 ms, no deeper scroll) is
  not sent.
- **Scroll depth is the window's.** `(deepest scrollY + viewport height) /
  document height`. A page that scrolls inside an inner element reports 100.
- **Web vitals** use `PerformanceObserver` directly; a browser without an
  entry type sends nothing for that metric (Safari: no CLS, no INP on older
  versions). LCP is reported for the hard page load only and ignored when the
  page started in a background tab. CLS is the largest session window (shifts
  under 1 s apart, 5 s at most), ignoring shifts within 500 ms of input, and
  restarts on each SPA pageview. INP is the worst interaction of the pageview,
  skipping one per 50, from `event` entries of 40 ms and more; a pageview
  with no such interaction sends no INP.
- **Link URLs lose their query and fragment** (`origin + path` only): they
  often carry tokens, e.g. presigned download links.
- **`r`** is `document.referrer` on every event, omitted when it is empty or
  the same host.
- **Prerendered pages** send nothing until they are activated; the first
  pageview goes out then.
- **Not sent at all** when `navigator.webdriver` is true or
  `window.featherstatDisabled === true`. The flag is read on every send, so it
  can be set or cleared at any time.
- **Nothing else is consulted.** Do Not Track, Global Privacy Control,
  `localhost`, and the user agent are not checked by the script. To keep
  development traffic out, do not load the script there (or set
  `featherstatDisabled`).
- **Nothing is stored**: no cookie, no `localStorage`, `sessionStorage` or
  IndexedDB, and nothing is read from them. Beacons waiting to be retried
  live in memory only.
- Including the script twice is harmless: the second copy does nothing.
