// Flows: what people do next — or did before — as a Sankey diagram on POST /api/flow.
// By page or by event name, from an anchor or from the session's start / end.
import { useMemo, useState } from 'react';
import { postFlow } from '../api/client';
import type { FlowRequest, FlowResponse } from '../api/types';
import { DataTable, type DataColumn } from '../components/DataTable';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Segmented, Toggle } from '../components/Overlay';
import { isMutedLabel, SankeyFlow } from '../components/SankeyFlow';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { useUrlJsonState } from '../components/useUrlJsonState';
import { ValueCombo } from '../components/ValueCombo';
import { formatShort } from '../lib/format';
import { useOnTick, useSchema } from '../lib/hooks';
import '../components/analysis.css';
import './FlowsPage.css';

interface Spec {
  by: 'path' | 'name';
  /** '' = session start (after) / session end (before). */
  anchor: string;
  direction: 'after' | 'before';
  depth: number;
  limit: number;
  filter: string;
}

const DEFAULT: Spec = { by: 'path', anchor: '', direction: 'after', depth: 4, limit: 6, filter: '' };
const DEPTHS = [2, 3, 4, 5, 6];
const LIMITS = [3, 4, 5, 6, 8, 10];

function parseSpec(raw: unknown): Spec | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Partial<Spec>;
  const int = (v: unknown, lo: number, hi: number, d: number) => (typeof v === 'number' && Number.isFinite(v) ? Math.max(lo, Math.min(hi, Math.round(v))) : d);
  return {
    by: r.by === 'name' ? 'name' : 'path',
    anchor: typeof r.anchor === 'string' ? r.anchor : '',
    direction: r.direction === 'before' ? 'before' : 'after',
    depth: int(r.depth, 2, 6, DEFAULT.depth),
    limit: int(r.limit, 2, 12, DEFAULT.limit),
    filter: typeof r.filter === 'string' ? r.filter : '',
  };
}

export default function FlowsPage() {
  const { schema } = useSchema();
  const events = schema?.datasets.find((d) => d.name === 'events') ?? null;
  const [spec, setSpec, settled] = useUrlJsonState<Spec>('q', parseSpec, () => DEFAULT);
  const set = (patch: Partial<Spec>) => setSpec((s) => ({ ...s, ...patch }));

  const body = useMemo<Omit<FlowRequest, 'from' | 'to'>>(
    () => ({ anchor: settled.anchor.trim() || null, direction: settled.direction, depth: settled.depth, filter: settled.filter.trim(), limit: settled.limit, by: settled.by }),
    [settled],
  );
  const key = JSON.stringify(body);
  // The answer travels with the question it belongs to, so a stale diagram keeps its own labels.
  const run = useOnTick(async (win, signal) => ({ body, res: await postFlow({ ...body, from: win.from, to: win.to }, signal) }), [key]);
  const shown = run.stale && run.error ? null : run.data;
  const stale = run.stale;
  const editing = JSON.stringify(spec) !== JSON.stringify(settled);
  const thing = spec.by === 'path' ? 'page' : 'event';

  return (
    <div className="page page--flows">
      <header className="page__head">
        <div>
          <h1 className="page__title">Flows</h1>
          <p className="page__sub">What people do next, or what they did before, session by session, {spec.by === 'path' ? 'page to page' : 'event to event'}.</p>
        </div>
        <div className="page__actions">
          <LatencyBadge ms={shown?.res.ms} stale={run.loading || editing} />
        </div>
      </header>

      <div className="ana-gap">
        <section className="panel panel--pad qb">
          <div className="ana-opts">
            <div className="ana-opt">
              <span className="qb__optlabel">Follow</span>
              <Segmented
                size="sm"
                ariaLabel="Flow by"
                value={spec.by}
                options={[{ value: 'path', label: 'Pages', title: 'Pageviews, by path' }, { value: 'name', label: 'Events', title: 'Every event, by name' }]}
                onChange={(by) => set({ by, anchor: '' })}
              />
            </div>
            <div className="ana-opt">
              <span className="qb__optlabel">Show</span>
              <Segmented
                size="sm"
                ariaLabel="Direction"
                value={spec.direction}
                options={[{ value: 'after', label: 'What happens after' }, { value: 'before', label: 'What happened before' }]}
                onChange={(direction) => set({ direction })}
              />
            </div>
            <div className="ana-opt ana-opt--combo">
              <span className="qb__optlabel">Anchor {thing}</span>
              <ValueCombo
                key={spec.by}
                dataset="events"
                field={spec.by}
                value={spec.anchor}
                onChange={(anchor) => set({ anchor })}
                placeholder={spec.direction === 'after' ? 'session start' : 'session end'}
                ariaLabel={`Anchor ${thing}`}
              />
            </div>
            <div className="ana-opt">
              <span className="qb__optlabel">Steps</span>
              <select className="select" value={spec.depth} aria-label="Number of steps" onChange={(e) => set({ depth: Number(e.target.value) })}>
                {DEPTHS.map((n) => <option key={n} value={n}>{n}</option>)}
              </select>
            </div>
            <div className="ana-opt">
              <span className="qb__optlabel">{spec.by === 'path' ? 'Pages' : 'Events'} per step</span>
              <select className="select" value={spec.limit} aria-label="Nodes per step" onChange={(e) => set({ limit: Number(e.target.value) })}>
                {[...new Set([...LIMITS, spec.limit])].sort((a, b) => a - b).map((n) => <option key={n} value={n}>{n}</option>)}
              </select>
            </div>
            <div className="ana-opt ana-opt--grow">
              <span className="qb__optlabel">Filter</span>
              <FilterInput value={spec.filter} onChange={(filter) => set({ filter })} dataset={events} placeholder="e.g. device:mobile channel:organic" ariaLabel="Global filter" />
            </div>
          </div>
        </section>

        {run.error && shown && <ErrorStrip message={`Refresh failed: ${run.error}`} onRetry={run.reload} />}

        {!shown ? (
          <section className="panel ana-state">
            {run.error ? <ErrorState message={run.error} onRetry={run.reload} /> : <Loading label="Tracing sessions" />}
          </section>
        ) : (shown.res.nodes ?? []).length === 0 ? (
          <section className="panel ana-state">
            <Empty
              title={shown.body.anchor ? `No session passes through “${shown.body.anchor}” in this window` : 'No sessions in this window'}
              hint={shown.body.anchor ? `Pick the anchor ${thing} from the suggestions, clear it to start from the session ${spec.direction === 'after' ? 'start' : 'end'}, or widen the time range.` : 'Widen the time range or relax the filter.'}
              action={shown.body.anchor ? <button type="button" className="btn btn--sm" onClick={() => set({ anchor: '' })}>Clear the anchor</button> : undefined}
            />
          </section>
        ) : (
          <Result res={shown.res} body={shown.body} stale={stale} onPick={(anchor) => set({ anchor })} onClear={() => set({ anchor: '' })} />
        )}
      </div>
    </div>
  );
}

function Result({ res, body, stale, onPick, onClear }: {
  res: FlowResponse; body: Omit<FlowRequest, 'from' | 'to'>; stale: boolean; onPick: (label: string) => void; onClear: () => void;
}) {
  const after = body.direction === 'after';
  const thing = body.by === 'path' ? 'page' : 'event';
  const start = res.nodes.filter((n) => n.step === 0).reduce((s, n) => s + n.count, 0);

  const [namedOnly, setNamedOnly] = useState(false);
  const table = useMemo(() => {
    const byId = new Map(res.nodes.map((n) => [n.id, n]));
    const rows: unknown[][] = [];
    for (const l of res.links) {
      const s = byId.get(l.source);
      const t = byId.get(l.target);
      if (!s || !t) continue;
      // `source` is the node nearer the anchor; in a "before" flow it is the later one in time.
      const [from, to] = after ? [s, t] : [t, s];
      if (namedOnly && (isMutedLabel(s.label) || isMutedLabel(t.label))) continue;
      const pos = (step: number) => (step === 0 ? (body.anchor ? 'anchor' : after ? 'start' : 'end') : `${after ? '+' : '−'}${step}`);
      rows.push([`${pos(from.step)} → ${pos(to.step)}`, from.label, to.label, l.count, s.count > 0 ? l.count / s.count : null, s.label]);
    }
    rows.sort((a, b) => (b[3] as number) - (a[3] as number));
    return rows;
  }, [res, after, namedOnly, body.anchor]);

  const label = (v: unknown) => {
    const s = String(v);
    return <span className={isMutedLabel(s) ? 'fl-muted' : undefined} title={s}>{s}</span>;
  };
  const columns: DataColumn[] = [
    { key: 'step', label: 'Step', mono: true, width: 120, sortable: false },
    { key: 'from', label: 'From', mono: true, render: label },
    { key: 'to', label: 'To', mono: true, render: label },
    { key: 'count', label: 'Sessions', align: 'right', render: (v) => (v as number).toLocaleString('en-US') },
    {
      key: 'share',
      label: after ? 'Share of “from”' : 'Share of “to”',
      align: 'left',
      sortable: true,
      width: 200,
      render: (v, row) =>
        v === null ? '–' : (
          <span className="sharebar" title={`${((v as number) * 100).toFixed(1)}% of the sessions on ${String(row[5])}`}>
            <i style={{ width: `${Math.max(1, (v as number) * 100)}%` }} />
            <span>{((v as number) * 100).toFixed(1)}%</span>
          </span>
        ),
    },
  ];

  return (
    <div className={`ana-gap${stale ? ' is-refreshing' : ''}`}>
      <section className="panel">
        <header className="panel__head">
          <h2 className="panel__title">
            {body.anchor ? (after ? `After ${body.anchor}` : `Before ${body.anchor}`) : after ? 'From the start of a session' : 'Up to the end of a session'}
          </h2>
          <span className="panel__sub">
            {formatShort(start)} sessions · time reads left to right · click {body.by === 'path' ? 'a page' : 'an event'} to anchor on it
          </span>
          <span className="ana-head-spacer" />
          {body.anchor && (
            <button type="button" className="btn btn--sm btn--ghost" onClick={onClear}>
              <Icon name="x" size={12} /> {after ? 'Back to session start' : 'Back to session end'}
            </button>
          )}
        </header>
        <div className="ana-body fl-diagram">
          <SankeyFlow nodes={res.nodes} links={res.links} direction={body.direction} hasAnchor={!!body.anchor} onPick={onPick} />
        </div>
        <p className="fl-key">
          <span><i className="fl-key__swatch" /> {body.by === 'path' ? 'a page' : 'an event'} keeps its colour across steps</span>
          <span><i className="fl-key__swatch fl-key__swatch--muted" /> <code>{after ? '(exit)' : '(entry)'}</code> the session {after ? 'ended' : 'started'} here · <code>(other)</code> everything outside the top {body.limit}</span>
        </p>
      </section>

      <section className="panel">
        <header className="panel__head">
          <h2 className="panel__title">Top transitions</h2>
          <span className="panel__sub">{table.length} links, largest first</span>
          <span className="ana-head-spacer" />
          <Toggle checked={namedOnly} onChange={setNamedOnly} label={`Named ${thing}s only`} />
        </header>
        <div className="fl-table">
          <DataTable columns={columns} rows={table} dense pageSize={25} emptyTitle="No transitions" />
        </div>
      </section>
    </div>
  );
}
