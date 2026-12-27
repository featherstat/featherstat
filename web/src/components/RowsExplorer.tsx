// The row explorer behind the Events and Logs pages (and requests / metrics / checks
// through the dataset switcher): filter bar, histogram of matches, facets, a windowed
// table with cursor paging, a detail panel and a live tail. State lives in the URL:
//   ?ds=<dataset>&filter=<filter>&cols=a,b,c&tail=1
import { memo, useCallback, useEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { postRows } from '../api/client';
import { subscribeTail, type LiveStatus } from '../api/live';
import type { Query, RowsResponse, SchemaDataset, SchemaField, TailItem, TimeseriesResult } from '../api/types';
import { formatBytes, formatCell, formatDuration, formatNumber, formatShort } from '../lib/format';
import { errorMessage, useBatchQuery, useElementSize, useSchema } from '../lib/hooks';
import { useStableSlots } from '../lib/palette';
import { useTime } from '../store/time';
import { TimeSeriesChart, type ChartSeries } from './charts/TimeSeriesChart';
import { FilterInput } from './FilterInput';
import { Icon } from './Icon';
import { LatencyBadge } from './LatencyBadge';
import { Popover, Segmented, Toggle } from './Overlay';
import { ConnBadge, EventChip, formatTs, freshWindow, termState, toggleTerm } from './RowsBits';
import { Empty, ErrorState, ErrorStrip, Loading } from './States';
import './RowsExplorer.css';

/** Rows kept in memory; past this the oldest are dropped and paging stops. */
const CAP = 5000;
const PAGE = 200;
const ROW_H = 26;
const OVERSCAN = 12;
const TAIL_BUFFER = 1000;
const FACET_LIMIT = 12;
const FACET_SHOWN = 6;

interface DatasetCfg {
  /** Field the histogram is stacked by. */
  stack: string;
  /** Fixed stack order + palette slots (semantic colours); otherwise the top 6 values. */
  stackSlots?: Record<string, number>;
  facets: string[];
  cols: string[];
}

const CFG: Record<string, DatasetCfg> = {
  events: {
    stack: 'name',
    facets: ['name', 'path', 'country', 'city', 'device', 'browser', 'os', 'source', 'channel', 'platform', 'site', 'origin'],
    cols: ['name', 'path', 'value', 'duration_ms', 'country', 'city', 'device', 'browser', 'source'],
  },
  logs: {
    stack: 'level',
    // error red, warn amber, info blue, debug neutral
    stackSlots: { error: 7, warn: 3, info: 0, debug: 8 },
    facets: ['service', 'host', 'level'],
    cols: ['level', 'service', 'host', 'message'],
  },
  requests: {
    stack: 'status_class',
    stackSlots: { '5xx': 7, '4xx': 3, '3xx': 6, '2xx': 0, '1xx': 8 },
    facets: ['service', 'host', 'kind', 'method', 'route', 'status_class'],
    cols: ['service', 'method', 'route', 'status', 'duration_ms', 'bytes', 'host'],
  },
  metrics: { stack: 'name', facets: ['name', 'host', 'service'], cols: ['name', 'value', 'host', 'service', 'tags'] },
  checks: { stack: 'monitor', facets: ['monitor', 'url', 'error'], cols: ['monitor', 'ok', 'status', 'latency_ms', 'error', 'url'] },
};

function cfgFor(name: string, ds: SchemaDataset | null): DatasetCfg {
  const known = CFG[name];
  if (!ds) return known ?? { stack: '', facets: [], cols: [] };
  const has = new Set(ds.fields.map((f) => f.name));
  if (ds.json_field) has.add(ds.json_field);
  if (known) {
    return { ...known, stack: has.has(known.stack) ? known.stack : '', facets: known.facets.filter((f) => has.has(f)), cols: known.cols.filter((f) => has.has(f)) };
  }
  const dims = ds.fields.filter((f) => f.role === 'dimension' && f.type === 'string').map((f) => f.name);
  return { stack: dims[0] ?? '', facets: dims.slice(0, 6), cols: ds.fields.filter((f) => f.type !== 'id').slice(0, 7).map((f) => f.name) };
}

const WIDTHS: Record<string, number> = {
  name: 132, path: 240, value: 96, duration_ms: 88, scroll: 64, country: 68, region: 120, city: 124, device: 80, browser: 108, os: 88,
  lang: 68, source: 116, channel: 88, site: 90, origin: 100, platform: 80, hostname: 130, referrer_host: 150, visitor_id: 176, session_id: 176,
  user_id: 196, level: 64, service: 110, host: 196, message: 460, kind: 64, method: 68, route: 280, status: 64, status_class: 64,
  bytes: 84, monitor: 140, ok: 60, latency_ms: 92, error: 220, url: 300, props: 340, attrs: 340, tags: 240, lat: 80, lng: 80,
};
const TS_W = 152;

interface Row {
  /** Unique within the page's lifetime. */
  k: number;
  ts: number;
  d: Record<string, unknown>;
}

interface RowsState {
  rows: Row[];
  next: string | null;
  loading: boolean;
  loadingMore: boolean;
  error: string | null;
  moreError: string | null;
  ms: number | null;
  /** Rows were dropped off the end to stay under CAP; the cursor no longer lines up. */
  truncated: boolean;
}

const EMPTY_ROWS: RowsState = { rows: [], next: null, loading: true, loadingMore: false, error: null, moreError: null, ms: null, truncated: false };

type Tone = 'bad' | 'warn' | 'dim' | '';

function rowTone(d: Record<string, unknown>): Tone {
  const level = d.level;
  if (level === 'error' || level === 'fatal') return 'bad';
  if (level === 'warn' || level === 'warning') return 'warn';
  if (level === 'debug' || level === 'trace') return 'dim';
  const status = d.status;
  if (typeof status === 'number' && 'route' in d) return status >= 500 ? 'bad' : status >= 400 ? 'warn' : '';
  if ('ok' in d && 'monitor' in d) return d.ok === 0 || d.ok === false ? 'bad' : '';
  return '';
}

function renderCell(field: string, v: unknown, dataset: string): ReactNode {
  if (v === null || v === undefined || v === '') return <span className="rx-null">–</span>;
  if (field === 'name' && dataset === 'events') return <EventChip name={v} />;
  if (field === 'level') return <span className={`rx-level rx-level--${String(v)}`}>{String(v)}</span>;
  if (field === 'ok') return v === 1 || v === true ? <span className="rx-ok">up</span> : <span className="rx-ok rx-ok--down">down</span>;
  if (typeof v === 'number') {
    if (field === 'duration_ms' || field === 'latency_ms') return formatDuration(v);
    if (field === 'bytes') return formatBytes(v);
    if (field === 'status') return <span className={v >= 500 ? 'rx-bad' : v >= 400 ? 'rx-warn' : undefined}>{v}</span>;
    if (field === 'scroll') return `${formatNumber(v)}%`;
    return formatCell(v);
  }
  if (typeof v === 'object') {
    const keys = Object.keys(v as object);
    if (!keys.length) return <span className="rx-null">–</span>;
    return (
      <span className="rx-json">
        {keys.slice(0, 6).map((k) => (
          <span key={k}><i>{k}</i>={formatCell((v as Record<string, unknown>)[k])} </span>
        ))}
        {keys.length > 6 ? '…' : ''}
      </span>
    );
  }
  return String(v);
}

function toRows(res: RowsResponse, seq: { current: number }): Row[] {
  const cols = res.columns ?? [];
  return (res.rows ?? []).map((r) => {
    const d: Record<string, unknown> = {};
    for (let i = 0; i < cols.length; i++) d[cols[i]] = r[i];
    return { k: seq.current++, ts: typeof d.ts === 'number' ? d.ts : 0, d };
  });
}

export interface RowsExplorerProps {
  title: string;
  blurb: string;
  /** One dataset fixes the page to it; several show a switcher. */
  datasets: string[];
}

export function RowsExplorer({ title, blurb, datasets }: RowsExplorerProps) {
  const { schema, error: schemaError, reload: reloadSchema } = useSchema();
  const [params, setParams] = useSearchParams();

  const dsParam = params.get('ds') ?? '';
  const dsName = datasets.includes(dsParam) ? dsParam : datasets[0];
  const dataset = schema?.datasets.find((d) => d.name === dsName) ?? null;
  const applied = params.get('filter') ?? '';
  const tailOn = params.get('tail') === '1';
  const colsParam = params.get('cols');
  const cfg = useMemo(() => cfgFor(dsName, dataset), [dsName, dataset]);
  const columns = useMemo(() => {
    const picked = colsParam !== null ? colsParam.split(',').filter(Boolean) : cfg.cols;
    return picked.length ? picked : cfg.cols;
  }, [colsParam, cfg]);

  const patch = useCallback(
    (changes: Record<string, string | null>) =>
      setParams(
        (p) => {
          const next = new URLSearchParams(p);
          for (const [k, v] of Object.entries(changes)) {
            if (v === null || v === '') next.delete(k);
            else next.set(k, v);
          }
          return next;
        },
        { replace: true },
      ),
    [setParams],
  );

  // ---- filter text: typed locally, committed to the URL after a pause or on Enter
  const [text, setText] = useState(applied);
  const appliedRef = useRef(applied);
  useEffect(() => {
    if (appliedRef.current !== applied) {
      appliedRef.current = applied;
      setText(applied);
    }
  }, [applied]);
  const commit = useCallback(
    (value: string) => {
      const v = value.trim();
      if (v === appliedRef.current) return;
      appliedRef.current = v;
      patch({ filter: v });
    },
    [patch],
  );
  useEffect(() => {
    const t = setTimeout(() => commit(text), 450);
    return () => clearTimeout(t);
  }, [text, commit]);

  const onToggleTerm = useCallback(
    (field: string, value: unknown, negate: boolean) => {
      const next = toggleTerm(appliedRef.current, field, value, negate);
      appliedRef.current = next;
      setText(next);
      patch({ filter: next });
    },
    [patch],
  );

  // ---- time
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  const live = useTime((s) => s.live);
  const zoom = useTime((s) => s.zoom);
  const zoomOut = useTime((s) => s.zoomOut);
  const canTail = range !== null && live;
  const tailActive = tailOn && canTail;

  // ---- rows
  const seq = useRef(0);
  const [rs, setRs] = useState<RowsState>(EMPTY_ROWS);
  const rsRef = useRef(rs);
  rsRef.current = rs;
  const [nonce, setNonce] = useState(0);
  const reqKey = `${dsName}|${applied}|${range ?? `${absFrom}-${absTo}`}|${nonce}`;
  const reqKeyRef = useRef(reqKey);
  reqKeyRef.current = reqKey;
  const req = useRef({ dataset: dsName, filter: applied, from: 0, to: 0 });
  const firstLoaded = useRef(false);
  const moreBusy = useRef(false);
  const pending = useRef<TailItem[]>([]);
  const [pendingN, setPendingN] = useState(0);
  const atTop = useRef(true);
  const scroller = useRef<HTMLDivElement | null>(null);
  const [selected, setSelected] = useState<Row | null>(null);

  const flush = useCallback(() => {
    const items = pending.current;
    if (!items.length) return;
    pending.current = [];
    setPendingN(0);
    const fresh: Row[] = items.map((i) => ({ k: seq.current++, ts: i.ts, d: i })).sort((a, b) => b.ts - a.ts);
    setRs((s) => {
      // The first page and the tail overlap by a moment: drop rows that are already listed.
      const minTs = fresh[fresh.length - 1].ts;
      const seen = new Set<string>();
      for (const r of s.rows) {
        if (r.ts < minTs) break;
        seen.add(JSON.stringify(r.d));
      }
      const add = seen.size ? fresh.filter((r) => !seen.has(JSON.stringify(r.d))) : fresh;
      if (!add.length) return s;
      const rows = [...add, ...s.rows];
      const over = rows.length > CAP;
      return { ...s, rows: over ? rows.slice(0, CAP) : rows, truncated: s.truncated || over };
    });
  }, []);

  useEffect(() => {
    const ac = new AbortController();
    firstLoaded.current = false;
    moreBusy.current = false;
    pending.current = [];
    setPendingN(0);
    setRs((s) => ({ ...s, loading: true, error: null, moreError: null }));
    req.current = { dataset: dsName, filter: applied, ...freshWindow() };
    postRows({ ...req.current, limit: PAGE }, ac.signal).then(
      (res) => {
        if (ac.signal.aborted) return;
        firstLoaded.current = true;
        atTop.current = true;
        scroller.current?.scrollTo({ top: 0 });
        setRs({ ...EMPTY_ROWS, rows: toRows(res, seq), next: res.next ?? null, loading: false, ms: res.ms });
        flush();
      },
      (e) => {
        if (ac.signal.aborted || (e instanceof DOMException && e.name === 'AbortError')) return;
        setRs({ ...EMPTY_ROWS, loading: false, error: errorMessage(e) });
      },
    );
    return () => ac.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reqKey]);

  // A different dataset has different rows: close the detail panel.
  useEffect(() => setSelected(null), [dsName]);

  const loadMore = useCallback(() => {
    const cur = rsRef.current;
    if (moreBusy.current || !cur.next || cur.loading || cur.truncated || cur.rows.length >= CAP) return;
    moreBusy.current = true;
    const key = reqKeyRef.current;
    setRs((s) => ({ ...s, loadingMore: true, moreError: null }));
    postRows({ ...req.current, limit: PAGE, before: cur.next }).then(
      (res) => {
        if (reqKeyRef.current !== key) return;
        moreBusy.current = false;
        setRs((s) => ({ ...s, rows: [...s.rows, ...toRows(res, seq)].slice(0, CAP), next: res.next ?? null, loadingMore: false, ms: res.ms }));
      },
      (e) => {
        if (reqKeyRef.current !== key) return;
        moreBusy.current = false;
        setRs((s) => ({ ...s, loadingMore: false, moreError: errorMessage(e) }));
      },
    );
  }, []);

  // ---- live tail
  const [tailStatus, setTailStatus] = useState<LiveStatus>('connecting');
  useEffect(() => {
    if (!tailActive) return;
    setTailStatus('connecting');
    return subscribeTail(
      dsName,
      applied,
      (t) => {
        if (!Array.isArray(t.items) || !t.items.length) return;
        const buf = pending.current;
        buf.push(...t.items);
        if (buf.length > TAIL_BUFFER) buf.splice(0, buf.length - TAIL_BUFFER);
        if (firstLoaded.current && atTop.current) flush();
        else setPendingN(buf.length);
      },
      setTailStatus,
    );
  }, [tailActive, dsName, applied, flush]);

  // ---- histogram + facets: one batch, refreshed on the global tick
  const queries = useMemo<Query[]>(() => {
    if (!dataset) return [];
    const count = [{ key: 'a', dataset: dsName, agg: 'count' }];
    const filter = applied || undefined;
    const out: Query[] = [{ id: 'rx:total', shape: 'timeseries', series: count, filter }];
    if (cfg.stack) out.push({ id: 'rx:hist', shape: 'timeseries', series: count, filter, group_by: [cfg.stack], limit: 6 });
    for (const f of cfg.facets) out.push({ id: `rx:f:${f}`, shape: 'table', series: count, filter, group_by: [f], limit: FACET_LIMIT });
    return out;
  }, [dataset, dsName, applied, cfg]);
  const batch = useBatchQuery(queries);
  const totalRes = batch.results['rx:total'];
  const histRes = batch.results['rx:hist'];
  const total = totalRes?.shape === 'timeseries' ? (totalRes.series[0]?.total ?? null) : null;
  const queryError = totalRes?.error ?? null;

  const scrollToTop = () => {
    scroller.current?.scrollTo({ top: 0 });
    atTop.current = true;
    flush();
  };

  if (!schema || !dataset) {
    return (
      <div className="page">
        <header className="page__head"><div><h1 className="page__title">{title}</h1><p className="page__sub">{blurb}</p></div></header>
        {schemaError ? <ErrorState message={schemaError} onRetry={reloadSchema} /> : schema ? <Empty title={`The server has no "${dsName}" dataset`} /> : <Loading label="Loading schema" />}
      </div>
    );
  }

  const labelOf = (name: string) => schema.datasets.find((d) => d.name === name)?.label ?? name;
  const allFields = [...dataset.fields.map((f) => f.name), ...(dataset.json_field ? [dataset.json_field] : [])];
  const setColumns = (cols: string[]) => patch({ cols: cols.join(',') === cfg.cols.join(',') ? null : cols.join(',') });

  return (
    <div className={`page rx${selected ? ' rx--detail' : ''}`}>
      <header className="page__head">
        <div>
          <h1 className="page__title">{title}</h1>
          <p className="page__sub">{blurb}</p>
        </div>
        <div className="page__actions">
          {datasets.length > 1 && (
            <Segmented
              ariaLabel="Dataset"
              value={dsName}
              options={datasets.map((d) => ({ value: d, label: labelOf(d) }))}
              onChange={(d) => {
                appliedRef.current = '';
                setText('');
                patch({ ds: d === datasets[0] ? null : d, filter: null, cols: null });
              }}
            />
          )}
        </div>
      </header>

      <div className="rx__bar">
        <FilterInput
          className="rx__filter"
          value={text}
          onChange={setText}
          dataset={dataset}
          onSubmit={() => commit(text)}
          placeholder={dsName === 'logs' ? 'Filter logs…  e.g. level:error service:backend timeout' : `Filter ${dataset.label.toLowerCase()}…  e.g. ${cfg.facets[0] ?? 'field'}:value -${cfg.facets[1] ?? 'field'}:value`}
          ariaLabel={`Filter ${dataset.label}`}
        />
        <span className="rx__count" title="Rows matching the filter in the selected time range">
          {total === null ? '…' : total.toLocaleString('en-US')} <span>matching</span>
        </span>
      </div>

      {queryError && <ErrorStrip message={queryError} />}
      {batch.error && <ErrorStrip message={`Refresh failed: ${batch.error}`} onRetry={batch.refetch} />}

      <section className="panel rx__histo">
        <header className="rx__phead">
          <span className="rx__ptitle">{dataset.label} over time{cfg.stack ? <em> by {cfg.stack}</em> : null}</span>
          <span className="rx__hint">drag to zoom · double-click to zoom out</span>
          <LatencyBadge
            ms={(histRes ?? totalRes)?.meta?.ms}
            source={(histRes ?? totalRes)?.meta?.source}
            rows={(histRes ?? totalRes)?.meta?.rows}
            stale={batch.loading}
          />
        </header>
        <div className="rx__histo-body">
          <Histo cfg={cfg} total={totalRes?.shape === 'timeseries' ? totalRes : null} hist={histRes?.shape === 'timeseries' ? histRes : null} loading={!totalRes && batch.loading} onZoom={zoom} onZoomOut={zoomOut} />
        </div>
      </section>

      <div className="rx__main">
        <aside className="panel rx__facets" aria-label="Facets">
          <header className="rx__phead">
            <span className="rx__ptitle">Facets</span>
            <LatencyBadge ms={batch.ms} stale={batch.loading} />
          </header>
          <div className="rx__facets-body">
            {cfg.facets.map((f) => (
              <Facet
                key={f}
                field={f}
                label={dataset.fields.find((x) => x.name === f)?.label ?? f}
                result={batch.results[`rx:f:${f}`]}
                filter={applied}
                onToggle={onToggleTerm}
              />
            ))}
            <p className="rx__facets-hint">Click a value to filter by it. <kbd>Alt</kbd> or <kbd>Shift</kbd>-click excludes it.</p>
          </div>
        </aside>

        <section className="panel rx__table">
          <header className="rx__phead">
            <span className="rx__ptitle">
              {rs.rows.length.toLocaleString('en-US')} <em>{rs.rows.length === 1 ? 'row' : 'rows'} loaded, newest first</em>
            </span>
            {tailActive && <ConnBadge status={tailStatus} liveLabel="Tailing" paused={pendingN > 0} />}
            <span className="rx__spacer" />
            <LatencyBadge ms={rs.ms} stale={rs.loading || rs.loadingMore} />
            <span title={canTail ? 'Prepend new rows as they arrive' : 'Live tail needs a live, relative time range'}>
              <Toggle checked={tailOn} onChange={(v) => patch({ tail: v ? '1' : null })} label="Live tail" />
            </span>
            <ColumnChooser all={allFields} value={columns} defaults={cfg.cols} onChange={setColumns} fields={dataset.fields} />
            <button type="button" className="iconbtn" title="Reload rows" aria-label="Reload rows" onClick={() => setNonce((n) => n + 1)}>
              <Icon name="refresh" size={14} />
            </button>
          </header>
          {tailOn && !canTail && <div className="rx__note">Live tail is paused: the time range is fixed. Choose a relative range to resume.</div>}
          <RowsTable
            scroller={scroller}
            dataset={dataset}
            columns={columns}
            state={rs}
            selectedKey={selected?.k ?? null}
            onSelect={(r) => setSelected((s) => (s?.k === r.k ? null : r))}
            onNearEnd={loadMore}
            onTop={(top) => {
              atTop.current = top;
              if (top) flush();
            }}
            onRetry={() => setNonce((n) => n + 1)}
          />
          {pendingN > 0 && (
            <button type="button" className="rx__newrows" onClick={scrollToTop}>
              <Icon name="arrowUp" size={12} /> {pendingN >= TAIL_BUFFER ? `${TAIL_BUFFER.toLocaleString('en-US')}+` : pendingN.toLocaleString('en-US')} new {pendingN === 1 ? 'row' : 'rows'}
            </button>
          )}
        </section>

        {selected && (
          <RowDetail row={selected} dataset={dataset} filter={applied} onToggle={onToggleTerm} onClose={() => setSelected(null)} />
        )}
      </div>
    </div>
  );
}

// ---------------------------------------------------------------- histogram

const Histo = memo(function Histo({ cfg, total, hist, loading, onZoom, onZoomOut }: {
  cfg: DatasetCfg;
  total: TimeseriesResult | null;
  hist: TimeseriesResult | null;
  loading: boolean;
  onZoom: (from: number, to: number) => void;
  onZoomOut: () => void;
}) {
  const names = useMemo(() => (hist ? hist.series.map((s) => String(s.group[cfg.stack] ?? '')) : []), [hist, cfg.stack]);
  const slotOf = useStableSlots(cfg.stackSlots ? [] : names);

  const view = useMemo(() => {
    if (!total) return null;
    const times = total.times;
    const all = total.series[0]?.values ?? [];
    if (!hist || !hist.series.length || hist.times.length !== times.length) {
      return { times, interval: total.interval, series: [{ id: 'all', name: 'All', values: all, total: total.series[0]?.total ?? null, slot: 0 }] as ChartSeries[] };
    }
    let series: ChartSeries[] = hist.series.map((s) => {
      const name = String(s.group[cfg.stack] ?? '');
      return { id: name, name: name || '(empty)', values: s.values, total: s.total, slot: cfg.stackSlots ? (cfg.stackSlots[name] ?? 8) : slotOf(name) };
    });
    if (cfg.stackSlots) {
      const order = Object.keys(cfg.stackSlots);
      const rank = (id: string) => (order.indexOf(id) < 0 ? order.length : order.indexOf(id));
      series = [...series].sort((a, b) => rank(a.id) - rank(b.id));
    }
    // Whatever the top groups do not cover is drawn as one neutral "other" series.
    const other = all.map((v, i) => Math.max(0, (v ?? 0) - series.reduce((sum, s) => sum + (s.values[i] ?? 0), 0)));
    const otherTotal = other.reduce((a, b) => a + b, 0);
    if (otherTotal > 0) series.push({ id: '\u0000other', name: 'other', values: other, total: otherTotal, slot: 8 });
    return { times, interval: total.interval, series };
  }, [total, hist, cfg, slotOf]);

  if (!view) return loading ? <Loading /> : <Empty title="No data in this window" />;
  return <TimeSeriesChart times={view.times} series={view.series} intervalMs={view.interval} style="bars" stacked legend="auto" onZoom={onZoom} onZoomOut={onZoomOut} />;
});

// ------------------------------------------------------------------- facets

function Facet({ field, label, result, filter, onToggle }: {
  field: string;
  label: string;
  result: ReturnType<typeof useBatchQuery>['results'][string] | undefined;
  filter: string;
  onToggle: (field: string, value: unknown, negate: boolean) => void;
}) {
  const [open, setOpen] = useState(true);
  const [all, setAll] = useState(false);
  const rows = result?.shape === 'table' ? result.rows : [];
  const max = Math.max(1, ...rows.map((r) => (typeof r[1] === 'number' ? r[1] : 0)));
  const shown = all ? rows : rows.slice(0, FACET_SHOWN);
  return (
    <div className="rx-facet">
      <button type="button" className="rx-facet__head" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        <Icon name="chevron" size={11} className={open ? '' : 'is-closed'} />
        <span>{label}</span>
        <code>{field}</code>
      </button>
      {open && (
        <div className="rx-facet__body">
          {!result ? (
            <div className="rx-facet__msg">…</div>
          ) : result.error !== undefined ? (
            <div className="rx-facet__msg rx-facet__msg--error" title={result.error}>could not load</div>
          ) : rows.length === 0 ? (
            <div className="rx-facet__msg">no values</div>
          ) : (
            shown.map((r) => {
              const value = r[0];
              const n = typeof r[1] === 'number' ? r[1] : 0;
              const state = termState(filter, field, value);
              const text = value === null || value === '' ? '(empty)' : String(value);
              return (
                <button
                  key={String(value)}
                  type="button"
                  className={`rx-facet__val${state ? ` is-${state}` : ''}`}
                  title={`${text}: ${n.toLocaleString('en-US')} rows\nClick: filter · Alt/Shift-click: exclude`}
                  onClick={(e) => onToggle(field, value, e.altKey || e.shiftKey)}
                >
                  <i style={{ width: `${Math.max(2, (n / max) * 100)}%` }} aria-hidden="true" />
                  <span className="rx-facet__text">{text}</span>
                  <span className="rx-facet__n">{formatShort(n)}</span>
                </button>
              );
            })
          )}
          {rows.length > FACET_SHOWN && (
            <button type="button" className="rx-facet__more" onClick={() => setAll((a) => !a)}>
              {all ? 'Show fewer' : `Show ${rows.length - FACET_SHOWN} more`}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

// ----------------------------------------------------------- column chooser

function ColumnChooser({ all, value, defaults, onChange, fields }: {
  all: string[];
  value: string[];
  defaults: string[];
  onChange: (cols: string[]) => void;
  fields: SchemaField[];
}) {
  const on = new Set(value);
  const toggle = (name: string) => {
    if (on.has(name)) {
      if (value.length > 1) onChange(value.filter((c) => c !== name));
    } else onChange([...value, name]);
  };
  return (
    <Popover
      align="end"
      className="rx-cols"
      trigger={({ toggle: t, open }) => (
        <button type="button" className={`btn btn--sm${open ? ' is-open' : ''}`} onClick={t} aria-haspopup="true" aria-expanded={open}>
          <Icon name="table" size={13} /> Columns <span className="rx-cols__n">{value.length}</span>
        </button>
      )}
    >
      {() => (
        <div className="rx-cols__panel">
          <div className="rx-cols__head">
            <span>Columns</span>
            <button type="button" className="btn btn--sm btn--ghost" onClick={() => onChange(defaults)}>Reset</button>
          </div>
          <div className="rx-cols__list">
            {all.map((name) => (
              <label key={name} className="rx-cols__item">
                <input type="checkbox" checked={on.has(name)} onChange={() => toggle(name)} />
                <span>{name}</span>
                <em>{fields.find((f) => f.name === name)?.type ?? 'json'}</em>
              </label>
            ))}
          </div>
        </div>
      )}
    </Popover>
  );
}

// -------------------------------------------------------------------- table

function RowsTable({ scroller, dataset, columns, state, selectedKey, onSelect, onNearEnd, onTop, onRetry }: {
  scroller: RefObject<HTMLDivElement | null>;
  dataset: SchemaDataset;
  columns: string[];
  state: RowsState;
  selectedKey: number | null;
  onSelect: (row: Row) => void;
  onNearEnd: () => void;
  onTop: (atTop: boolean) => void;
  onRetry: () => void;
}) {
  const [setEl, size, el] = useElementSize<HTMLDivElement>();
  const [scrollTop, setScrollTop] = useState(0);
  const raf = useRef(0);
  const { rows } = state;

  const attach = useCallback(
    (node: HTMLDivElement | null) => {
      scroller.current = node;
      setEl(node);
    },
    [scroller, setEl],
  );

  const onScroll = () => {
    if (raf.current) return;
    raf.current = requestAnimationFrame(() => {
      raf.current = 0;
      if (!el) return;
      setScrollTop(el.scrollTop);
      onTop(el.scrollTop < 4);
      if (el.scrollTop + el.clientHeight > el.scrollHeight - 800) onNearEnd();
    });
  };
  useEffect(() => () => cancelAnimationFrame(raf.current), []);

  // A first page that does not fill the viewport still has to pull the next one.
  useEffect(() => {
    if (el && state.next && !state.loading && rows.length * ROW_H < el.clientHeight + 400) onNearEnd();
  }, [el, state.next, state.loading, rows.length, size.height, onNearEnd]);

  const fields = useMemo(() => new Map(dataset.fields.map((f) => [f.name, f])), [dataset]);
  const widths = columns.map((c) => WIDTHS[c] ?? 124);
  const template = `${TS_W}px ${widths.map((w, i) => (i === widths.length - 1 ? `minmax(${w}px, 1fr)` : `${w}px`)).join(' ')}`;
  const minWidth = TS_W + widths.reduce((a, b) => a + b, 0) + 16;
  const isRight = (c: string) => fields.get(c)?.type === 'number' && c !== 'status' && c !== 'ok';
  const mono = (c: string) => c === 'message' || c === 'path' || c === 'route' || c === 'url' || c === 'error' || c.endsWith('_id') || c === 'host';

  const start = Math.max(0, Math.floor(scrollTop / ROW_H) - OVERSCAN);
  const end = Math.min(rows.length, Math.ceil((scrollTop + (size.height || 600)) / ROW_H) + OVERSCAN);
  const capped = rows.length >= CAP || state.truncated;

  return (
    <div className={`rx-scroll${state.loading && rows.length ? ' is-refreshing' : ''}`} ref={attach} onScroll={onScroll} style={{ ['--rx-cols' as string]: template }}>
      <div className="rx-head" role="row" style={{ minWidth }}>
        <span>Time</span>
        {columns.map((c) => (
          <span key={c} className={isRight(c) ? 'is-right' : undefined} title={c}>{fields.get(c)?.label ?? c}</span>
        ))}
      </div>
      {state.error ? (
        <ErrorState message={state.error} onRetry={onRetry} />
      ) : rows.length === 0 ? (
        state.loading ? <Loading label="Loading rows" /> : <Empty title="No rows match" hint="Widen the time range or loosen the filter." />
      ) : (
        <div className="rx-body" style={{ height: rows.length * ROW_H, minWidth }}>
          <div className="rx-window" style={{ transform: `translateY(${start * ROW_H}px)` }}>
            {rows.slice(start, end).map((r) => {
              const tone = rowTone(r.d);
              return (
                <div
                  key={r.k}
                  role="row"
                  tabIndex={0}
                  className={`rx-row${tone ? ` rx-row--${tone}` : ''}${r.k === selectedKey ? ' is-selected' : ''}`}
                  onClick={() => onSelect(r)}
                  onKeyDown={(e) => e.key === 'Enter' && onSelect(r)}
                >
                  <span className="rx-cell rx-cell--ts">{formatTs(r.ts)}</span>
                  {columns.map((c) => (
                    <span key={c} className={`rx-cell${isRight(c) ? ' is-right' : ''}${mono(c) ? ' is-mono' : ''}`}>
                      {renderCell(c, r.d[c], dataset.name)}
                    </span>
                  ))}
                </div>
              );
            })}
          </div>
        </div>
      )}
      {rows.length > 0 && (
        <div className="rx-foot" style={{ minWidth }}>
          {state.moreError ? (
            <>Could not load more: {state.moreError} <button type="button" className="btn btn--sm" onClick={onNearEnd}>Retry</button></>
          ) : state.loadingMore ? (
            'Loading older rows…'
          ) : capped ? (
            `Showing the newest ${CAP.toLocaleString('en-US')} rows. Narrow the time range or the filter to see older ones.`
          ) : state.next ? (
            <button type="button" className="btn btn--sm btn--ghost" onClick={onNearEnd}>Load older rows</button>
          ) : (
            'End of the time range.'
          )}
        </div>
      )}
    </div>
  );
}

// ------------------------------------------------------------- detail panel

function RowDetail({ row, dataset, filter, onToggle, onClose }: {
  row: Row;
  dataset: SchemaDataset;
  filter: string;
  onToggle: (field: string, value: unknown, negate: boolean) => void;
  onClose: () => void;
}) {
  const [copied, setCopied] = useState(false);
  const types = useMemo(() => new Map(dataset.fields.map((f) => [f.name, f.type])), [dataset]);
  const json = dataset.json_field;
  const d = row.d;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented && !(e.target instanceof HTMLInputElement)) onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  // Text fields are searched by bare words, so they get no value filter. Ids (64-bit, sent as
  // strings) filter like any other value — but only when the row actually has one.
  const filterable = (field: string, v: unknown): boolean => {
    const t = types.get(field);
    if (v !== null && typeof v === 'object') return false;
    if (t === 'string' || t === 'bool') return true;
    if (t === 'id') return (typeof v === 'string' || typeof v === 'number') && v !== '';
    if (t === 'number') return typeof v === 'number' && Number.isInteger(v);
    return false;
  };
  const scalar = (v: unknown) => v === null || ['string', 'number', 'boolean'].includes(typeof v);

  const actions = (field: string, v: unknown) => {
    const state = termState(filter, field, v);
    return (
      <span className="rx-kv__act">
        <button type="button" className={state === 'on' ? 'is-on' : undefined} title={`Filter by ${field}:${formatCell(v)}`} aria-label="Filter by this value" onClick={() => onToggle(field, v, false)}>
          <Icon name="plus" size={11} />
        </button>
        <button type="button" className={state === 'off' ? 'is-on' : undefined} title={`Exclude ${field}:${formatCell(v)}`} aria-label="Exclude this value" onClick={() => onToggle(field, v, true)}>
          <Icon name="x" size={11} />
        </button>
      </span>
    );
  };

  const keys = Object.keys(d).filter((k) => k !== 'ts' && k !== json);
  const extra = json && d[json] && typeof d[json] === 'object' ? (d[json] as Record<string, unknown>) : null;
  const sessionId = dataset.name === 'events' && typeof d.session_id === 'string' && d.session_id ? d.session_id : null;
  const traceId = dataset.name === 'spans' ? d.trace_id : dataset.name === 'logs' ? extra?.trace_id : null;
  const lead = dataset.text_field && typeof d[dataset.text_field] === 'string' ? (d[dataset.text_field] as string) : '';

  const copy = () => {
    void navigator.clipboard?.writeText(JSON.stringify(d, null, 2)).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    });
  };

  return (
    <aside className={`panel rx__detail${rowTone(d) ? ` rx__detail--${rowTone(d)}` : ''}`} aria-label="Row details">
      <header className="rx__phead">
        <span className="rx__ptitle rx__ptitle--mono">{formatTs(row.ts)}</span>
        <span className="rx__spacer" />
        <button type="button" className="btn btn--sm btn--ghost" onClick={copy}><Icon name={copied ? 'check' : 'copy'} size={13} /> {copied ? 'Copied' : 'JSON'}</button>
        <button type="button" className="iconbtn" onClick={onClose} aria-label="Close details"><Icon name="x" size={14} /></button>
      </header>
      <div className="rx__detail-body">
        {lead && (
          <div className="rx__lead">
            {dataset.name === 'events' ? <EventChip name={lead} /> : null}
            {dataset.name === 'logs' && typeof d.level === 'string' ? <span className={`rx-level rx-level--${d.level}`}>{d.level}</span> : null}
            {dataset.name !== 'events' && <pre>{lead}</pre>}
            {dataset.name === 'events' && typeof d.path === 'string' && <code>{d.path}</code>}
          </div>
        )}
        {sessionId && (
          <Link className="btn btn--sm rx__open" to={`/sessions?session=${encodeURIComponent(sessionId)}`}>
            <Icon name="sessions" size={13} /> Open session
          </Link>
        )}

        {typeof traceId === 'string' && traceId && (
          <Link className="btn btn--sm rx__open" to={`/traces?trace=${encodeURIComponent(traceId)}&at=${row.ts}`}>
            <Icon name="traces" size={13} /> Open trace
          </Link>
        )}

        <h3 className="rx__h">Fields</h3>
        <dl className="rx-kv">
          {keys.map((k) => {
            const v = d[k];
            const empty = v === null || v === undefined || v === '';
            return (
              <div key={k} className="rx-kv__row">
                <dt title={k}>{k}</dt>
                <dd className={empty ? 'is-null' : undefined}>
                  {empty ? '–' : typeof v === 'object' ? <pre>{JSON.stringify(v, null, 2)}</pre> : String(v)}
                </dd>
                {filterable(k, v) ? actions(k, v) : <span className="rx-kv__act" />}
              </div>
            );
          })}
        </dl>

        {json && (
          <>
            <h3 className="rx__h">{json}</h3>
            {extra && Object.keys(extra).length > 0 ? (
              <>
                <dl className="rx-kv">
                  {Object.entries(extra).map(([k, v]) => (
                    <div key={k} className="rx-kv__row">
                      <dt title={`${json}.${k}`}><i>{json}.</i>{k}</dt>
                      <dd>{v !== null && typeof v === 'object' ? <pre>{JSON.stringify(v, null, 2)}</pre> : formatCellRaw(v)}</dd>
                      {scalar(v) && v !== null && v !== '' ? actions(`${json}.${k}`, v) : <span className="rx-kv__act" />}
                    </div>
                  ))}
                </dl>
                <pre className="rx__json">{JSON.stringify(extra, null, 2)}</pre>
              </>
            ) : (
              <p className="rx__none">No {json} on this row.</p>
            )}
          </>
        )}
      </div>
    </aside>
  );
}

const formatCellRaw = (v: unknown): string => (v === null || v === undefined ? '–' : String(v));
