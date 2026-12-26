// Retention: who comes back. Cohorts of actors who first did X inside the global
// window, and the share of each cohort seen again (doing Y) in each later period.
import { useMemo, useState } from 'react';
import { postRetention, tzOffsetMin } from '../api/client';
import type { RetentionRequest, RetentionResponse } from '../api/types';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Segmented } from '../components/Overlay';
import { averageRetention, periodLabel, RetentionCurve, RetentionGrid } from '../components/RetentionGrid';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { useUrlJsonState } from '../components/useUrlJsonState';
import { formatRatio, formatShort } from '../lib/format';
import { useOnTick, useSchema } from '../lib/hooks';
import { useTime } from '../store/time';
import '../components/analysis.css';
import './RetentionPage.css';

type Spec = Omit<RetentionRequest, 'from' | 'to'>;

const DEFAULT: Spec = { start_filter: 'name:pageview', return_filter: '', unit: 'day', periods: 8, actor: 'user', filter: '' };
const PERIOD_OPTIONS = [4, 5, 6, 7, 8, 10, 12, 14, 21, 30];
const UNIT_MS = { day: 86_400_000, week: 604_800_000 } as const;

function parseSpec(raw: unknown): Spec | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Partial<Spec>;
  const str = (v: unknown, d: string) => (typeof v === 'string' ? v : d);
  return {
    start_filter: str(r.start_filter, DEFAULT.start_filter),
    return_filter: str(r.return_filter, ''),
    unit: r.unit === 'week' ? 'week' : 'day',
    periods: typeof r.periods === 'number' && r.periods >= 2 && r.periods <= 60 ? Math.round(r.periods) : DEFAULT.periods,
    actor: r.actor === 'visitor' ? 'visitor' : 'user',
    filter: str(r.filter, ''),
  };
}

export default function RetentionPage() {
  const { schema } = useSchema();
  const events = schema?.datasets.find((d) => d.name === 'events') ?? null;
  const [spec, setSpec, settled] = useUrlJsonState<Spec>('q', parseSpec, () => DEFAULT);
  const [mode, setMode] = useState<'percent' | 'count'>('percent');
  const set = (patch: Partial<Spec>) => setSpec((s) => ({ ...s, ...patch }));
  const span = useTime((s) => s.to - s.from);
  const setRange = useTime((s) => s.setRange);

  const body = useMemo<Spec>(
    () => ({ ...settled, start_filter: settled.start_filter.trim(), return_filter: settled.return_filter.trim(), filter: settled.filter.trim() }),
    [settled],
  );
  const key = JSON.stringify(body);
  const run = useOnTick((win, signal) => postRetention({ ...body, tz_offset_min: tzOffsetMin(), from: win.from, to: win.to }, signal), [key]);
  const shown: RetentionResponse | null = run.stale && run.error ? null : run.data;
  const stale = run.stale;
  const editing = JSON.stringify(spec) !== JSON.stringify(settled);
  const noun = spec.actor === 'user' ? 'users' : 'visitors';
  const narrow = span < 2 * UNIT_MS[spec.unit];

  return (
    <div className="page page--retention">
      <header className="page__head">
        <div>
          <h1 className="page__title">Retention</h1>
          <p className="page__sub">Of the people who first did something, how many came back, cohort by cohort, over the selected time range.</p>
        </div>
        <div className="page__actions">
          <LatencyBadge ms={shown?.ms} stale={run.loading || editing} />
        </div>
      </header>

      <div className="ana-gap">
        <section className="panel panel--pad qb">
          <div className="ana-opts">
            <div className="ana-opt ana-opt--grow">
              <span className="qb__optlabel">First did</span>
              <FilterInput value={spec.start_filter} onChange={(start_filter) => set({ start_filter })} dataset={events} placeholder="empty = anything, e.g. name:signup" ariaLabel="Cohort event filter" />
            </div>
            <div className="ana-opt ana-opt--grow">
              <span className="qb__optlabel">Came back and did</span>
              <FilterInput value={spec.return_filter} onChange={(return_filter) => set({ return_filter })} dataset={events} placeholder="empty = anything, e.g. name:search" ariaLabel="Return event filter" />
            </div>
            <div className="ana-opt ana-opt--grow">
              <span className="qb__optlabel">Filter everything</span>
              <FilterInput value={spec.filter} onChange={(filter) => set({ filter })} dataset={events} placeholder="e.g. platform:web -device:bot" ariaLabel="Global filter" />
            </div>
          </div>
          <div className="ana-opts">
            <div className="ana-opt">
              <span className="qb__optlabel">Cohorts by</span>
              <Segmented size="sm" ariaLabel="Cohort unit" value={spec.unit} options={[{ value: 'day', label: 'Day' }, { value: 'week', label: 'Week' }]} onChange={(unit) => set({ unit })} />
            </div>
            <div className="ana-opt">
              <span className="qb__optlabel">Periods</span>
              <select className="select" value={spec.periods} aria-label="Number of periods" onChange={(e) => set({ periods: Number(e.target.value) })}>
                {[...new Set([...PERIOD_OPTIONS, spec.periods])].sort((a, b) => a - b).map((n) => <option key={n} value={n}>{n} {spec.unit === 'week' ? 'weeks' : 'days'}</option>)}
              </select>
            </div>
            <div className="ana-opt">
              <span className="qb__optlabel">Follow</span>
              <Segmented
                size="sm"
                ariaLabel="Actor"
                value={spec.actor}
                options={[{ value: 'user', label: 'Signed-in users' }, { value: 'visitor', label: 'Anonymous visitors' }]}
                onChange={(actor) => set({ actor })}
              />
            </div>
            <p className={`ana-hint rt-hint${spec.actor === 'visitor' ? ' rt-hint--warn' : ''}`}>
              <Icon name={spec.actor === 'visitor' ? 'alert' : 'clock'} size={13} />
              <span>
                {spec.actor === 'visitor'
                  ? `Anonymous visitor ids are cookieless and rotate every day, so a visitor cannot be recognised on a later ${spec.unit === 'week' ? 'day or week' : 'day'}: everything after ${periodLabel(0, spec.unit)} will read as zero. `
                  : 'Anonymous visitor ids rotate daily by design, so only signed-in users (events that carry a user_id) can be followed across days. '}
                {spec.actor === 'visitor' && <button type="button" onClick={() => set({ actor: 'user' })}>Follow signed-in users instead</button>}
              </span>
            </p>
          </div>
        </section>

        {run.error && shown && <ErrorStrip message={`Refresh failed: ${run.error}`} onRetry={run.reload} />}

        {!shown ? (
          <section className="panel ana-state">
            {run.error ? <ErrorState message={run.error} onRetry={run.reload} /> : <Loading label="Building cohorts" />}
          </section>
        ) : (shown.cohorts ?? []).length === 0 ? (
          <section className="panel ana-state">
            <Empty
              title="No cohorts in this window"
              hint={spec.actor === 'user' ? 'No signed-in user matched “first did” in the selected time range.' : 'No visitor matched “first did” in the selected time range.'}
              action={<button type="button" className="btn btn--sm" onClick={() => setRange('30d')}>Look at the last 30 days</button>}
            />
          </section>
        ) : (
          <Result res={shown} periods={body.periods} noun={noun} stale={stale} mode={mode} setMode={setMode} narrow={narrow} onWiden={() => setRange(spec.unit === 'week' ? '90d' : '30d')} />
        )}
      </div>
    </div>
  );
}

function Result({ res, periods, noun, stale, mode, setMode, narrow, onWiden }: {
  res: RetentionResponse; periods: number; noun: string; stale: boolean;
  mode: 'percent' | 'count'; setMode: (m: 'percent' | 'count') => void; narrow: boolean; onWiden: () => void;
}) {
  const unit = res.unit === 'week' ? 'week' : 'day';
  const cohorts = res.cohorts;
  const average = useMemo(() => averageRetention(cohorts, periods), [cohorts, periods]);
  const total = cohorts.reduce((s, c) => s + c.size, 0);
  const p1 = average[1];
  // The furthest period (past the first) that at least one cohort has reached.
  let lastIndex = -1;
  for (let i = average.length - 1; i > 1 && lastIndex < 0; i--) if (average[i].ratio !== null) lastIndex = i;
  const lastReached = lastIndex > 1 ? average[lastIndex] : null;

  return (
    <div className={`ana-gap${stale ? ' is-refreshing' : ''}`}>
      <div className="rt-top">
        <div className="rt-tiles">
          <section className="panel ana-tile">
            <span className="ana-tile__label">In cohorts</span>
            <span className="ana-tile__value" title={total.toLocaleString('en-US')}>{formatShort(total)}</span>
            <span className="ana-tile__sub">{noun} in {cohorts.length} {cohorts.length === 1 ? 'cohort' : 'cohorts'}</span>
          </section>
          <section className="panel ana-tile">
            <span className="ana-tile__label">{periodLabel(1, unit)} retention</span>
            <span className="ana-tile__value">{p1 && p1.ratio !== null ? formatRatio(p1.ratio, p1.ratio < 0.1 ? 2 : 1) : '–'}</span>
            <span className="ana-tile__sub">{p1 && p1.ratio !== null ? `${p1.retained.toLocaleString('en-US')} of ${p1.base.toLocaleString('en-US')} came back` : `no cohort has reached ${periodLabel(1, unit).toLowerCase()} yet`}</span>
          </section>
          <section className="panel ana-tile">
            <span className="ana-tile__label">{lastIndex > 1 ? `${periodLabel(lastIndex, unit)} retention` : 'Later periods'}</span>
            <span className="ana-tile__value">{lastReached && lastReached.ratio !== null ? formatRatio(lastReached.ratio, lastReached.ratio < 0.1 ? 2 : 1) : '–'}</span>
            <span className="ana-tile__sub">{lastReached ? `${lastReached.retained.toLocaleString('en-US')} of ${lastReached.base.toLocaleString('en-US')} · the furthest period reached` : 'not reached yet'}</span>
          </section>
        </div>
        <section className="panel rt-curvepanel">
          <header className="panel__head">
            <h2 className="panel__title">Average retention</h2>
            <span className="panel__sub">across cohorts, weighted by size · only periods a cohort has reached</span>
          </header>
          <div className="ana-body">
            <RetentionCurve average={average} unit={unit} noun={noun} />
          </div>
        </section>
      </div>

      <section className="panel">
        <header className="panel__head">
          <h2 className="panel__title">Cohorts</h2>
          <span className="panel__sub">rows: when {noun} first did it · columns: {unit}s since</span>
          <span className="ana-head-spacer" />
          <Segmented size="sm" ariaLabel="Cell value" value={mode} options={[{ value: 'percent', label: '%' }, { value: 'count', label: 'Count' }]} onChange={setMode} />
        </header>
        <RetentionGrid cohorts={cohorts} unit={unit} periods={periods} mode={mode} noun={noun} />
        {narrow && (
          <p className="ana-hint rt-narrow">
            <Icon name="clock" size={13} />
            <span>The selected time range holds fewer than two {unit}s, so there is little to compare. <button type="button" onClick={onWiden}>Widen the range</button></span>
          </p>
        )}
      </section>
    </div>
  );
}
