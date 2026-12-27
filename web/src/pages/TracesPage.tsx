// Traces: requests into the services, newest or slowest first, and one trace as a waterfall.
// State lives in the URL: ?filter=<filter over spans>&sort=slowest&trace=<trace id>&at=<ms>
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { getTrace, getTraces } from '../api/client';
import type { Query, TraceDetail, TraceEntry } from '../api/types';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { formatTs, freshWindow, splitTerms, toggleTerm } from '../components/RowsBits';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { formatCell, formatNumber } from '../lib/format';
import { errorMessage, useAsync, useBatchQuery, useSchema } from '../lib/hooks';
import { buildTree, formatMs, visibleRows, type SpanRow, type TraceTree } from '../lib/trace';
import { useTime } from '../store/time';
import './TracesPage.css';

const PAGE = 50;
const CAP = 1000;

export default function TracesPage() {
  const [params, setParams] = useSearchParams();
  const trace = params.get('trace');
  const at = Number(params.get('at')) || null;
  const patch = useCallback(
    (changes: Record<string, string | null>, replace = true) =>
      setParams((p) => {
        const next = new URLSearchParams(p);
        for (const [k, v] of Object.entries(changes)) {
          if (v) next.set(k, v);
          else next.delete(k);
        }
        return next;
      }, { replace }),
    [setParams],
  );
  if (trace) return <TraceView key={trace} id={trace} at={at} onClose={() => patch({ trace: null, at: null }, false)} />;
  return (
    <TraceList
      filter={params.get('filter') ?? ''}
      slowest={params.get('sort') === 'slowest'}
      patch={patch}
      onOpen={(t) => patch({ trace: t.trace_id, at: String(t.ts) }, false)}
    />
  );
}

// --------------------------------------------------------------------- list

function TraceList({ filter, slowest, patch, onOpen }: {
  filter: string;
  slowest: boolean;
  patch: (changes: Record<string, string | null>, replace?: boolean) => void;
  onOpen: (t: TraceEntry) => void;
}) {
  const { schema } = useSchema();
  const dataset = schema?.datasets.find((d) => d.name === 'spans') ?? null;

  // filter text → URL after a pause or on Enter
  const [text, setText] = useState(filter);
  useEffect(() => setText(filter), [filter]);
  const commit = useCallback((v: string) => { if (v.trim() !== filter) patch({ filter: v.trim() }); }, [filter, patch]);
  useEffect(() => {
    const t = setTimeout(() => commit(text), 450);
    return () => clearTimeout(t);
  }, [text, commit]);

  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  const [nonce, setNonce] = useState(0);
  const sort = slowest ? 'slowest' : 'newest';
  const win = useRef({ from: 0, to: 0 });
  const [more, setMore] = useState<{ rows: TraceEntry[]; next: string | null; busy: boolean; error: string | null } | null>(null);
  const first = useAsync((signal) => {
    win.current = freshWindow();
    setMore(null);
    return getTraces({ ...win.current, filter, sort, limit: PAGE }, signal);
  }, [filter, sort, range, absFrom, absTo, nonce]);
  const rows = useMemo(() => [...(first.data?.traces ?? []), ...(more?.rows ?? [])], [first.data, more]);
  const next = more ? more.next : (first.data?.next ?? null);

  const loadMore = () => {
    const page = first.data;
    if (!next || more?.busy) return;
    const had = more?.rows ?? [];
    setMore({ rows: had, next, busy: true, error: null });
    // (an answer that comes after the filter changed belongs to a list that is gone)
    const still = (put: () => void) => { if (shown.current === page) put(); };
    getTraces({ ...win.current, filter, sort, limit: PAGE, before: next }).then(
      (r) => still(() => setMore({ rows: [...had, ...r.traces], next: r.next, busy: false, error: null })),
      (e) => still(() => setMore({ rows: had, next, busy: false, error: errorMessage(e) })),
    );
  };
  const shown = useRef(first.data);
  shown.current = first.data;

  const queries = useMemo<Query[]>(() => [{
    id: 'tr:summary',
    shape: 'scalar',
    filter: `entry:*${filter ? ` ${filter}` : ''}`,
    series: [
      { key: 'a', dataset: 'spans', agg: 'count', label: 'Requests' },
      { key: 'b', dataset: 'spans', agg: 'count', filter: 'status:error', label: 'Errors' },
      { key: 'c', dataset: 'spans', agg: 'p50', field: 'duration_ms', label: 'Median' },
      { key: 'd', dataset: 'spans', agg: 'p95', field: 'duration_ms', label: 'p95' },
    ],
  }], [filter]);
  const batch = useBatchQuery(queries);
  const summary = batch.results['tr:summary'];
  const val = (k: string) => (summary?.shape === 'scalar' ? (summary.values.find((v) => v.key === k)?.value ?? null) : null);
  const count = val('a');
  const errors = val('b');
  const longest = rows.reduce((m, r) => Math.max(m, r.duration_ms), 0);
  const errorsOnly = splitTerms(filter).includes('status:error');

  return (
    <div className="page tr">
      <header className="page__head">
        <div>
          <h1 className="page__title">Traces</h1>
          <p className="page__sub">Requests followed through your services. Open one to see which step took the time.</p>
        </div>
      </header>

      <div className="tr__strip">
        <Stat label="Traced requests" value={count === null ? '–' : formatNumber(count, 0)} />
        <Stat label="Failed" value={count === null || errors === null ? '–' : count === 0 ? '0%' : `${((errors / count) * 100).toFixed(1)}%`} />
        <Stat label="Median" value={val('c') === null ? '–' : formatMs(val('c')!)} />
        <Stat label="95% finish within" value={val('d') === null ? '–' : formatMs(val('d')!)} />
      </div>
      {batch.error && <ErrorStrip message={`Summary refresh failed: ${batch.error}`} onRetry={batch.refetch} />}

      <div className="tr__bar">
        <FilterInput className="tr__filter" value={text} onChange={setText} dataset={dataset} onSubmit={() => commit(text)} placeholder="Filter traces…  e.g. service:api duration_ms:>500 checkout" ariaLabel="Filter traces" />
        <button type="button" className={`btn btn--sm${errorsOnly ? ' is-on' : ''}`} aria-pressed={errorsOnly} onClick={() => patch({ filter: toggleTerm(filter, 'status', 'error', false) })}>
          <Icon name="alert" size={13} /> Failed only
        </button>
        <div className="seg" role="group" aria-label="Order">
          <button type="button" className={`seg__btn${slowest ? '' : ' is-on'}`} aria-pressed={!slowest} onClick={() => patch({ sort: null })}>Newest</button>
          <button type="button" className={`seg__btn${slowest ? ' is-on' : ''}`} aria-pressed={slowest} onClick={() => patch({ sort: 'slowest' })}>Slowest</button>
        </div>
      </div>

      <section className="panel tr__list">
        <header className="tr__phead">
          <span className="tr__ptitle">{rows.length.toLocaleString('en-US')} <em>{rows.length === 1 ? 'request' : 'requests'} {slowest ? 'shown, slowest first' : 'loaded'}</em></span>
          <span className="tr__spacer" />
          <LatencyBadge ms={first.data?.ms} stale={first.loading} />
          <button type="button" className="iconbtn" title="Reload traces" aria-label="Reload traces" onClick={() => setNonce((n) => n + 1)}><Icon name="refresh" size={14} /></button>
        </header>
        <div className="tr__scroll">
          {first.error ? (
            <ErrorState message={first.error} onRetry={() => setNonce((n) => n + 1)} />
          ) : rows.length === 0 ? (
            first.loading ? <Loading label="Loading traces" /> : filter ? (
              <Empty title="No traces match" hint="Widen the time range or loosen the filter." />
            ) : (
              <Empty title="No traces in this time range" hint="Traces come from OpenTelemetry, which most languages and frameworks support without code changes." action={<Link className="btn btn--sm" to="/help#backend">How to send them</Link>} />
            )
          ) : (
            <table className="tr-table">
              <thead><tr><th>Started</th><th>Duration</th><th>Service</th><th>Request</th><th>Result</th></tr></thead>
              <tbody>
                {rows.map((r, i) => (
                  <tr key={`${r.trace_id}${r.span_id}${i}`} tabIndex={0} onClick={() => onOpen(r)} onKeyDown={(e) => e.key === 'Enter' && onOpen(r)}>
                    <td className="tr-mono tr-ts">{formatTs(r.ts)}</td>
                    <td className="tr-mono"><span className="tr-len"><i style={{ width: `${Math.max(2, (r.duration_ms / longest) * 100)}%` }} className={r.status === 'error' ? 'is-bad' : undefined} /></span>{formatMs(r.duration_ms)}</td>
                    <td>{r.service}</td>
                    <td className="tr-mono tr-name" title={r.name}>{r.name}{r.entry === 'service' && <span className="tag tr-tag" title="Part of a trace that began in another service">called by another service</span>}</td>
                    <td>{r.status === 'error' ? <span className="tr-bad" title={r.message || undefined}><Icon name="alert" size={12} /> failed</span> : <span className="tr-dim">ok</span>}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          {rows.length > 0 && (
            <div className="tr__foot">
              {more?.error ? <>Could not load more: {more.error} <button type="button" className="btn btn--sm" onClick={loadMore}>Retry</button></>
                : more?.busy ? 'Loading older traces…'
                  : slowest ? `The ${PAGE} slowest in this time range.`
                    : rows.length >= CAP ? `Showing the newest ${CAP.toLocaleString('en-US')}. Narrow the time range or the filter to see older ones.`
                      : next ? <button type="button" className="btn btn--sm btn--ghost" onClick={loadMore}>Load older traces</button> : 'End of the time range.'}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}

const Stat = ({ label, value }: { label: string; value: string }) => (
  <section className="panel tr__stat"><span className="tr__stat-label">{label}</span><span className="tr__stat-value">{value}</span></section>
);

// ---------------------------------------------------------------- one trace

function TraceView({ id, at, onClose }: { id: string; at: number | null; onClose: () => void }) {
  const t = useAsync((signal) => getTrace(id, at, signal), [id, at]);
  const tree = useMemo(() => (t.data ? buildTree(t.data.spans) : null), [t.data]);
  const [selected, setSelected] = useState<number | null>(null);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented || e.target instanceof HTMLInputElement) return;
      if (selected !== null) setSelected(null);
      else onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose, selected]);
  const top = tree?.rows[0]?.span;
  const row = tree?.rows.find((r) => r.key === selected) ?? null;

  return (
    <div className={`page tr${row ? ' tr--detail' : ''}`}>
      <header className="tr__top">
        <button type="button" className="btn btn--sm" onClick={onClose}><Icon name="back" size={13} /> Traces</button>
        <h1 className="tr__title">{top ? top.name : 'Trace'}</h1>
        {tree && (tree.errors > 0 ? <span className="tr-bad"><Icon name="alert" size={12} /> {tree.errors} failed {tree.errors === 1 ? 'step' : 'steps'}</span> : null)}
        <span className="tr__spacer" />
        <LatencyBadge ms={t.data?.ms} stale={t.loading} />
      </header>
      {t.error && !t.data ? <section className="panel"><ErrorState message={t.error} onRetry={t.reload} /></section>
        : !t.data || !tree || !top ? <section className="panel"><Loading label="Loading trace" /></section>
          : (
            <>
              <dl className="tr__facts">
                <div><dt>Started</dt><dd>{formatTs(top.ts)}</dd></div>
                <div><dt>Took</dt><dd>{formatMs(tree.total)}</dd></div>
                <div><dt>Steps</dt><dd>{t.data.spans.length.toLocaleString('en-US')}{t.data.truncated ? ' (first ones only)' : ''}</dd></div>
                <div><dt>Services</dt><dd className="tr__legend">{tree.services.map((s) => <span key={s}><i style={{ background: colour(tree, s) }} />{s}</span>)}</dd></div>
                <div><dt>Trace id</dt><dd className="tr-mono">{id}</dd></div>
              </dl>
              {tree.rows.some((r) => r.orphan) && (
                <p className="tr__note"><Icon name="alert" size={12} /> Part of this trace is missing. A service on the way may not send its traces here, or its data has not arrived yet.</p>
              )}
              <div className="tr__main">
                <Waterfall data={t.data} tree={tree} selected={selected} onSelect={(k) => setSelected(k === selected ? null : k)} />
                {row && <SpanPanel row={row} data={t.data} tree={tree} onClose={() => setSelected(null)} />}
              </div>
            </>
          )}
    </div>
  );
}

const colour = (tree: TraceTree, service: string) => {
  const i = tree.services.indexOf(service);
  return i >= 0 && i < 7 ? `var(--series-${i + 1})` : 'var(--series-overflow)';
};

const logsOf = (data: TraceDetail, row: SpanRow) => data.logs.filter((l) => l.span_id === row.span.span_id);

function Waterfall({ data, tree, selected, onSelect }: { data: TraceDetail; tree: TraceTree; selected: number | null; onSelect: (key: number) => void }) {
  const [folded, setFolded] = useState<ReadonlySet<number>>(() => new Set());
  const rows = useMemo(() => visibleRows(tree.rows, folded), [tree, folded]);
  const logged = useMemo(() => {
    const m = new Map<string, boolean>();
    for (const l of data.logs) if (l.span_id) m.set(l.span_id, (m.get(l.span_id) ?? false) || l.level === 'error');
    return m;
  }, [data]);
  const toggle = (k: number) => setFolded((f) => {
    const n = new Set(f);
    if (!n.delete(k)) n.add(k);
    return n;
  });
  const pct = (ms: number) => Math.min(100, Math.max(0, (ms / tree.total) * 100));
  return (
    <section className="panel tr__fall">
      <div className="wf wf--head"><span>Step</span><span className="wf__ms">Took</span><span className="wf__axis">{[0, 0.25, 0.5, 0.75, 1].map((f) => <i key={f} style={{ left: `${f * 100}%` }}>{f === 0 ? '0' : formatMs(tree.total * f)}</i>)}</span></div>
      <div className="tr__scroll">
        {rows.map((r) => {
          const s = r.span;
          const left = pct(r.start);
          const width = pct(s.duration_ms);
          const bad = s.status === 'error';
          return (
            <div key={r.key} className={`wf${selected === r.key ? ' is-selected' : ''}`} role="button" tabIndex={0} aria-pressed={selected === r.key} onClick={() => onSelect(r.key)}
              onKeyDown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); onSelect(r.key); } }}>
              <span className="wf__name" style={{ paddingLeft: 8 + Math.min(r.depth, 16) * 14 }} title={`${s.service}: ${s.name}`}>
                {r.children > 0 ? (
                  <button type="button" className={`wf__fold${folded.has(r.key) ? '' : ' is-open'}`} aria-label={folded.has(r.key) ? 'Show the steps inside' : 'Hide the steps inside'} aria-expanded={!folded.has(r.key)} onClick={(e) => { e.stopPropagation(); toggle(r.key); }}>
                    <Icon name="chevron" size={11} />
                  </button>
                ) : <i className="wf__fold" />}
                <i className="wf__dot" style={{ background: colour(tree, s.service) }} />
                <span className="wf__text">{s.name}</span>
                {bad && <Icon name="alert" size={12} className="tr-bad" />}
                {logged.has(s.span_id) && <Icon name="logs" size={12} className={logged.get(s.span_id) ? 'tr-bad' : 'tr-dim'} />}
              </span>
              <span className="wf__ms">{formatMs(s.duration_ms)}</span>
              <span className="wf__lane">
                <i className={`wf__bar${bad ? ' is-bad' : ''}`} style={{ left: `${left}%`, width: `max(2px, ${width}%)`, background: colour(tree, s.service) }} />
              </span>
            </div>
          );
        })}
      </div>
    </section>
  );
}

/** `{http: {route: '/x'}}` → `http.route = /x`: the names OpenTelemetry uses. */
function flat(v: Record<string, unknown>, prefix = ''): [string, unknown][] {
  return Object.entries(v).flatMap(([k, x]) => (x !== null && typeof x === 'object' && !Array.isArray(x) ? flat(x as Record<string, unknown>, `${prefix}${k}.`) : [[`${prefix}${k}`, x] as [string, unknown]]));
}

function SpanPanel({ row, data, tree, onClose }: { row: SpanRow; data: TraceDetail; tree: TraceTree; onClose: () => void }) {
  const s = row.span;
  const logs = logsOf(data, row);
  const attrs = flat(s.attrs ?? {});
  const facts: [string, string][] = [
    ['Service', s.service],
    ['Host', s.host],
    ['Kind', KIND[s.kind] ?? s.kind],
    ['Began', `${formatMs(row.start)} into the trace`],
    ['Took', `${formatMs(s.duration_ms)} (${((s.duration_ms / tree.total) * 100).toFixed(1)}% of the trace)`],
    ['Source', [s.site, s.origin].filter(Boolean).join(' · ')],
  ];
  return (
    <aside className="panel tr__side" aria-label="Step details">
      <header className="tr__phead">
        <span className="tr__ptitle" title={s.name}>{s.name}</span>
        <span className="tr__spacer" />
        <button type="button" className="iconbtn" onClick={onClose} aria-label="Close step"><Icon name="x" size={14} /></button>
      </header>
      <div className="tr__side-body">
        {s.status === 'error' && <p className="tr__error"><Icon name="alert" size={13} /> {s.message || 'This step failed.'}</p>}
        <dl className="tr-kv">{facts.filter(([, v]) => v).map(([k, v]) => <div key={k}><dt>{k}</dt><dd>{v}</dd></div>)}</dl>
        {logs.length > 0 && (
          <>
            <h3 className="tr__h">Log lines</h3>
            {logs.map((l, i) => <div key={i} className={`tr-log${l.level === 'error' ? ' is-bad' : ''}`}><b>{l.level}</b><pre>{l.message}</pre></div>)}
          </>
        )}
        <h3 className="tr__h">Attributes</h3>
        {attrs.length === 0 ? <p className="tr-dim">None were sent with this step.</p> : (
          <dl className="tr-kv tr-kv--mono">{attrs.map(([k, v]) => <div key={k}><dt title={k}>{k}</dt><dd>{typeof v === 'string' ? v : formatCell(v)}</dd></div>)}</dl>
        )}
      </div>
    </aside>
  );
}

const KIND: Record<string, string> = {
  server: 'Request received',
  client: 'Call to something else',
  producer: 'Message sent',
  consumer: 'Message received',
  internal: 'Work inside the service',
};
