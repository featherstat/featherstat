// Funnels: ordered-step conversion on POST /api/funnel. The definition lives in `?q=`
// (shareable), runs against the global time range, re-runs when it changes (debounced)
// and on every live tick, and can be saved to a dashboard as a `funnel` widget.
import { useMemo, useState } from 'react';
import { getValues, postFunnel } from '../api/client';
import type { Actor, FunnelGroup, FunnelResponse, FunnelSpec, FunnelStepResult } from '../api/types';
import { FunnelChart } from '../components/charts/FunnelChart';
import { FunnelBuilder, humanize, MAX_STEPS, runnableSteps, WINDOW_PRESETS } from '../components/FunnelBuilder';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Menu, Segmented, type MenuItem } from '../components/Overlay';
import { SaveFunnelDialog } from '../components/SaveFunnelDialog';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { useUrlJsonState } from '../components/useUrlJsonState';
import { formatDuration, formatRatio, formatShort } from '../lib/format';
import { useAsync, useOnTick, useSchema } from '../lib/hooks';
import { useCan } from '../store/auth';
import { tipProps } from '../lib/tip';
import { quoteValue } from '../lib/vars';
import '../components/analysis.css';
import './FunnelsPage.css';

const DAY = 86_400_000;

const base = { window_ms: DAY, actor: 'visitor' as Actor, filter: '', group_by: null };

/** Templates that work on any site: they use only the events the tracker sends by itself.
 *  The ones marked "edit" carry a placeholder path or event name to replace with your own. */
const EXAMPLES: { name: string; spec: FunnelSpec }[] = [
  {
    name: 'Page view → Stayed and read → Followed an outbound link',
    spec: {
      ...base,
      steps: [
        { label: 'Viewed a page', filter: 'name:pageview' },
        { label: 'Stayed and read', filter: 'name:engage' },
        { label: 'Followed an outbound link', filter: 'name:outbound' },
      ],
    },
  },
  {
    name: 'Page view → File download, by device',
    spec: {
      ...base,
      steps: [
        { label: 'Viewed a page', filter: 'name:pageview' },
        { label: 'Downloaded a file', filter: 'name:download' },
      ],
      group_by: 'device',
    },
  },
  {
    name: 'Home page → Another page (edit the path)',
    spec: {
      ...base,
      steps: [
        { label: 'Landed on the home page', filter: 'name:pageview path:/' },
        { label: 'Opened the page you care about', filter: 'name:pageview path:/pricing*' },
      ],
    },
  },
  {
    name: 'Page view → Your own event (edit the event)',
    spec: {
      ...base,
      steps: [
        { label: 'Viewed a page', filter: 'name:pageview' },
        { label: 'Did the thing you track', filter: 'name:your_event' },
      ],
    },
  },
];

/** Events the tracker sends without any code of yours; everything else is the site's own. */
const STANDARD_EVENTS = new Set(['pageview', 'engage', 'outbound', 'download', 'js_error', 'web_vital']);

const ACTORS: Actor[] = ['visitor', 'user', 'session'];
const ACTOR_NOUN: Record<Actor, [string, string]> = { visitor: ['visitor', 'visitors'], user: ['signed-in user', 'signed-in users'], session: ['session', 'sessions'] };

function parseSpec(raw: unknown): FunnelSpec | null {
  if (!raw || typeof raw !== 'object') return null;
  const r = raw as Partial<FunnelSpec>;
  if (!Array.isArray(r.steps)) return null;
  const steps = r.steps
    .filter((s) => s && typeof s === 'object')
    .slice(0, MAX_STEPS)
    .map((s) => ({ label: typeof s.label === 'string' ? s.label : '', filter: typeof s.filter === 'string' ? s.filter : '' }));
  while (steps.length < 2) steps.push({ label: `Step ${steps.length + 1}`, filter: '' });
  return {
    steps,
    window_ms: typeof r.window_ms === 'number' && r.window_ms > 0 ? r.window_ms : DAY,
    actor: ACTORS.includes(r.actor as Actor) ? (r.actor as Actor) : 'visitor',
    filter: typeof r.filter === 'string' ? r.filter : '',
    group_by: typeof r.group_by === 'string' && r.group_by ? r.group_by : null,
  };
}

const windowLabel = (ms: number) => WINDOW_PRESETS.find((w) => w.ms === ms)?.label ?? formatDuration(ms);

export default function FunnelsPage() {
  const canEdit = useCan('editor');
  const { schema } = useSchema();
  const events = schema?.datasets.find((d) => d.name === 'events') ?? null;
  const [spec, setSpec, settled] = useUrlJsonState<FunnelSpec>('q', parseSpec, () => EXAMPLES[0].spec);
  const [saving, setSaving] = useState(false);
  const names = useAsync((signal) => getValues({ dataset: 'events', field: 'name', limit: 100 }, signal), []);
  const eventNames = useMemo(() => (names.data?.values ?? []).map((v) => String(v.value ?? '')).filter(Boolean), [names.data]);

  // Templates from this server's own data: a page view, then each of its most common own events.
  const examples = useMemo<MenuItem[]>(() => {
    const own = eventNames.filter((n) => !STANDARD_EVENTS.has(n)).slice(0, 4);
    return [
      ...EXAMPLES.map((e) => ({ label: e.name, onSelect: () => setSpec(e.spec) })),
      ...own.map((n, i) => ({
        label: `Page view → ${humanize(n)}`,
        divider: i === 0,
        onSelect: () => setSpec({ ...base, steps: [{ label: 'Viewed a page', filter: 'name:pageview' }, { label: humanize(n), filter: `name:${quoteValue(n)}` }] }),
      })),
    ];
  }, [eventNames, setSpec]);

  // What is actually sent: only steps that have a filter.
  const body = useMemo<FunnelSpec>(
    () => ({
      steps: runnableSteps(settled.steps),
      window_ms: settled.window_ms,
      actor: settled.actor,
      filter: (settled.filter ?? '').trim(),
      group_by: settled.group_by || null,
    }),
    [settled],
  );
  const usable = body.steps.length >= 2;
  const key = JSON.stringify(body);

  const run = useOnTick<FunnelResponse | null>(
    async (win, signal) => (usable ? postFunnel({ ...body, from: win.from, to: win.to }, signal) : null),
    [key],
  );
  // Keep the previous picture (dimmed) while a changed definition is being answered,
  // but not once the new definition has been refused.
  const shown: FunnelResponse | null = run.stale && run.error ? null : run.data;
  const stale = run.stale;
  const editing = JSON.stringify(spec) !== JSON.stringify(settled);

  return (
    <div className="page page--funnels">
      <header className="page__head">
        <div>
          <h1 className="page__title">Funnels</h1>
          <p className="page__sub">How many get from the first step to the last, in order. The link in the address bar reproduces this funnel.</p>
        </div>
        <div className="page__actions">
          <LatencyBadge ms={shown?.ms} stale={run.loading || editing} />
          <Menu
            align="end"
            trigger={({ toggle, open }) => (
              <button type="button" className={`btn${open ? ' is-open' : ''}`} onClick={toggle} aria-haspopup="menu" aria-expanded={open}>
                Examples <Icon name="chevron" size={13} />
              </button>
            )}
            items={examples}
          />
          {canEdit && (
            <button type="button" className="btn btn--primary" disabled={!usable} onClick={() => setSaving(true)}>
              <Icon name="save" size={14} /> Save to dashboard…
            </button>
          )}
        </div>
      </header>

      <div className="ana-gap">
        <section className="panel panel--pad">
          <FunnelBuilder value={spec} onChange={setSpec} events={events} eventNames={eventNames} />
        </section>

        {run.error && shown && <ErrorStrip message={`Refresh failed: ${run.error}`} onRetry={run.reload} />}

        {!usable ? (
          <section className="panel ana-state">
            <Empty title="Give at least two steps a filter" hint="Pick an event for each step, or type a filter such as name:signup." />
          </section>
        ) : !shown ? (
          <section className="panel ana-state">
            {run.error ? <ErrorState message={run.error} onRetry={run.reload} /> : <Loading label="Running funnel" />}
          </section>
        ) : (
          <Result res={shown} body={body} stale={stale} />
        )}
      </div>

      {saving && <SaveFunnelDialog spec={body} defaultTitle={`${body.steps[0].label} → ${body.steps[body.steps.length - 1].label}`} onClose={() => setSaving(false)} />}
    </div>
  );
}

function Result({ res, body, stale }: { res: FunnelResponse; body: FunnelSpec; stale: boolean }) {
  const steps = res.steps ?? [];
  if (!steps.length) return <section className="panel ana-state"><Empty title="The server returned no steps" /></section>;
  const first = steps[0];
  const last = steps[steps.length - 1];
  const [one, many] = ACTOR_NOUN[body.actor];
  const noun = (n: number) => (n === 1 ? one : many);
  // The step that loses the largest share of the people who reached the one before it.
  let worst: FunnelStepResult | null = null;
  for (const s of steps.slice(1)) if (!worst || s.conv_prev < worst.conv_prev) worst = s;
  const overall = first.count > 0 ? last.count / first.count : 0;
  const pct = (overall * 100).toFixed(overall >= 0.1 || overall === 0 ? 1 : 2);

  return (
    <div className={`ana-gap${stale ? ' is-refreshing' : ''}`}>
      <div className="ana-tiles fn-tiles">
        <section className="panel ana-tile ana-tile--hero">
          <span className="ana-tile__label">Overall conversion</span>
          <span className="ana-tile__value">{first.count > 0 ? pct : '–'}<small>%</small></span>
          <span className="ana-tile__sub" title={`${first.label} → ${last.label}`}>{first.label} → {last.label}</span>
        </section>
        <section className="panel ana-tile">
          <span className="ana-tile__label">Entered</span>
          <span className="ana-tile__value" title={first.count.toLocaleString('en-US')}>{formatShort(first.count)}</span>
          <span className="ana-tile__sub">{noun(first.count)} did “{first.label}”</span>
        </section>
        <section className="panel ana-tile">
          <span className="ana-tile__label">Completed</span>
          <span className="ana-tile__value" title={last.count.toLocaleString('en-US')}>{formatShort(last.count)}</span>
          <span className="ana-tile__sub">reached “{last.label}” within {windowLabel(body.window_ms)}</span>
        </section>
        <section className="panel ana-tile">
          <span className="ana-tile__label">Biggest drop-off</span>
          <span className="ana-tile__value">{worst && first.count > 0 ? formatRatio(1 - worst.conv_prev) : '–'}</span>
          <span className="ana-tile__sub" title={worst ? `before “${worst.label}”` : undefined}>{worst && first.count > 0 ? `lost before “${worst.label}”` : 'nobody entered the funnel'}</span>
        </section>
      </div>

      <section className="panel">
        <header className="panel__head">
          <h2 className="panel__title">Conversion by step</h2>
          <span className="panel__sub">
            {many} · steps within {windowLabel(body.window_ms)} of the first · % of entrants on the right, median time from the previous step beside the count
          </span>
        </header>
        <div className="ana-body fn-chart">
          {first.count === 0 ? (
            <Empty title="Nobody entered this funnel in this window" hint="Check the first step's filter, widen the time range, or count by a different actor." />
          ) : (
            <FunnelChart steps={steps} />
          )}
        </div>
      </section>

      {body.group_by && <Breakdown field={body.group_by} steps={steps} groups={res.groups ?? []} />}
    </div>
  );
}

function Breakdown({ field, steps, groups }: { field: string; steps: FunnelStepResult[]; groups: FunnelGroup[] }) {
  const [mode, setMode] = useState<'first' | 'prev'>('first');
  const rows = useMemo(
    () => [...groups].sort((a, b) => (b.counts[0] ?? 0) - (a.counts[0] ?? 0)),
    [groups],
  );
  const conv = (counts: number[], i: number): number | null => {
    const base = mode === 'first' ? counts[0] : counts[i - 1];
    return base > 0 ? (counts[i] ?? 0) / base : null;
  };
  const totalConv = (i: number): number | null => {
    const base = mode === 'first' ? steps[0]?.count : steps[i - 1]?.count;
    return base > 0 ? steps[i].count / base : null;
  };

  return (
    <section className="panel">
      <header className="panel__head">
        <h2 className="panel__title">By {field}</h2>
        <span className="panel__sub">top {rows.length || ''} groups by entrants</span>
        <span className="ana-head-spacer" />
        <Segmented
          size="sm"
          ariaLabel="Conversion relative to"
          value={mode}
          options={[{ value: 'first', label: '% of entrants' }, { value: 'prev', label: '% of previous step' }]}
          onChange={setMode}
        />
      </header>
      {rows.length === 0 ? (
        <div className="ana-state"><Empty title="No groups" hint={`No entrant carries a value for ${field} in this window.`} /></div>
      ) : (
        <div className="dtable dtable--dense fn-groups">
          <table>
            <thead>
              <tr>
                <th>{field}</th>
                <th className="is-right">Entered</th>
                {steps.slice(1).map((s, i) => <th key={i} title={s.label}><span className="fn-groups__th">{i + 2}. {s.label}</span></th>)}
                <th className="is-right">Overall</th>
              </tr>
            </thead>
            <tbody>
              <tr className="fn-groups__all">
                <td>All</td>
                <td className="is-right">{steps[0].count.toLocaleString('en-US')}</td>
                {steps.slice(1).map((s, i) => <td key={i}><ConvCell ratio={totalConv(i + 1)} count={s.count} head={`All · ${s.label}`} mode={mode} /></td>)}
                <td className="is-right">{formatRatio(steps[0].count > 0 ? steps[steps.length - 1].count / steps[0].count : null, 2)}</td>
              </tr>
              {rows.map((g) => {
                const name = g.group === '' || g.group === null ? '(none)' : String(g.group);
                const entered = g.counts[0] ?? 0;
                const done = g.counts[steps.length - 1] ?? 0;
                return (
                  <tr key={name}>
                    <td title={name}>{name}</td>
                    <td className="is-right">{entered.toLocaleString('en-US')}</td>
                    {steps.slice(1).map((s, i) => (
                      <td key={i}><ConvCell ratio={conv(g.counts, i + 1)} count={g.counts[i + 1] ?? 0} head={`${name} · ${s.label}`} mode={mode} /></td>
                    ))}
                    <td className="is-right">{formatRatio(entered > 0 ? done / entered : null, 2)}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </div>
      )}
    </section>
  );
}

function ConvCell({ ratio, count, head, mode }: { ratio: number | null; count: number; head: string; mode: 'first' | 'prev' }) {
  return (
    <span
      className="fn-cell"
      tabIndex={0}
      {...tipProps(head, () => [
        { color: 'var(--series-1)', value: count.toLocaleString('en-US'), name: 'reached this step' },
        { value: formatRatio(ratio, 2), name: mode === 'first' ? 'of entrants' : 'of the previous step' },
      ])}
    >
      <span className="fn-cell__track" aria-hidden="true"><i style={{ width: `${Math.max(0, Math.min(100, (ratio ?? 0) * 100))}%` }} /></span>
      <span className="fn-cell__pct">{formatRatio(ratio)}</span>
      <span className="fn-cell__n">{formatShort(count)}</span>
    </span>
  );
}
