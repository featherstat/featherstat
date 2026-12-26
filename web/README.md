# Featherstat web dashboard

Vite + React + TypeScript (strict). Hand-written CSS on design tokens; dark by default, light via the top-bar toggle.
Everything is coded against `../docs/API.md`.

## Run

```sh
npm install
npm run dev        # http://localhost:5180: proxies /api (incl. the /api/live WebSocket), /e and /t.js to http://localhost:7700
npm run typecheck  # tsc --noEmit
npm run build      # typecheck, then build into web/dist (served by the Rust server at / with SPA fallback)
```

The server does not have to be running to develop: every view shows an inline error state when a request fails.

## Layout

```
src/
  main.tsx, App.tsx     entry; routes (one lazily loaded file per page)
  nav.ts                the left navigation entries
  api/
    types.ts            every request/response type in API.md
    client.ts           one function per endpoint
    live.ts             WebSocket helper: auto-reconnect, ref-counted subscriptions
  store/
    time.ts             global time + refresh state (zustand), mirrored into the URL
    ui.ts               theme, nav state, connectivity, latency of the last batch
  lib/
    hooks.ts            useBatchQuery, useOnTick, usePoll, useAsync, useSchema, …
    format.ts           numbers, units (ms / bytes / % / short), times
    palette.ts          categorical + sequential colours, stable colour slots
    vars.ts             $variable substitution in filters
    widgets.ts          widget model: types, defaults, widget → queries, CSV, import/export
    tip.ts              shared tooltip for the DOM/SVG charts
  components/           reusable: charts/, QueryBuilder, FilterInput, TimePicker, DataTable,
                        LatencyBadge, ResultView, Overlay (Modal/Popover/Menu/Segmented), States, Shell
  widgets/              dashboard widget frame, bodies and the widget editor
  pages/                one file per route
  styles/               tokens.css (design tokens, both themes), app.css
```

## Conventions

- **One batch per refresh.** A page gathers its queries and calls `useBatchQuery(queries)` once; it re-sends on every
  time tick, skips a tick while the previous request is in flight and stops while the tab is hidden.
- **Time is global.** Read `useTime()`; never keep a private time range. `zoom(from, to)` is what chart drags call.
- **Every answer shows its latency.** Put a `<LatencyBadge ms={meta.ms} />` next to anything the server answered.
- **Colour** comes from `--series-1..8` / `lib/palette.ts` in that fixed order; text never takes a series colour.
- **Widget `display` keys** (stored as-is by the server): `style` (`line|area|bars`), `stacked`, `unit`
  (`""|ms|bytes|%|short`), `decimals`, `sparkline` and `invert` (value widgets: a decrease is good), `y_min` / `y_max`
  (time series: pin the y axis), `columns` (tables: `{"<column name>": {"unit", "decimals"}}` per-column overrides:
  `decimals` is never applied to `count` / `uniq` columns), `text` (notes).
- **Tick-driven fetches** that are not `/api/query` batches (funnel, retention, flow, monitors) use `useOnTick(fn, deps)`;
  it keeps the previous answer, flagged `stale`, while a changed question is in flight.
