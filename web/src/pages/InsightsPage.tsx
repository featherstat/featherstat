// Insights: what is unusual right now (a feed the server keeps), why a number moved
// (POST /api/insights/explain) and whether two groups of visitors behave differently
// (POST /api/insights/impact). The two tools keep their question in the URL, so a
// question can be shared, and other pages link here with one prefilled.
import { useEffect, useMemo, useState, type ReactNode } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { ProjectTag } from '../components/ProjectBits';
import { useScope } from '../store/scope';
import {
  dismissFinding, getFindingAlert, getInsightExamples, getInsightSettings, listFindings, postExplain, postImpact, putInsightSettings, scanInsights,
} from '../api/client';
import type {
  ExplainFinding, ExplainRequest, ExplainResponse, Finding, FindingAlert, ImpactDimension, ImpactGroup, ImpactRequest, ImpactResponse,
  InsightExamples, InsightSeries, InsightSettings, InsightUnit,
} from '../api/insights';
import type { AlertRuleInput, Query, QuerySeries } from '../api/types';
import { AlertForm } from '../components/AlertForm';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Menu, Modal, Segmented, Toggle, type MenuItem } from '../components/Overlay';
import { QueryBuilder } from '../components/QueryBuilder';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { useUrlJsonState } from '../components/useUrlJsonState';
import { formatAgo, formatDateTime, formatNumber } from '../lib/format';
import { errorMessage, useAsync, usePoll, useSchema } from '../lib/hooks';
import { EXPLAIN_PRESET_MS as PRESET_MS, explainLink, explainQuery as toQuery, type ExplainPreset as Preset, type ExplainState } from '../lib/insights';
import { encodeExplore } from '../lib/widgets';
import { useCan } from '../store/auth';
import '../components/analysis.css';
import './InsightsPage.css';

const MIN = 60_000;
const HOUR = 3_600_000;
const DAY = 86_400_000;

type Tab = 'feed' | 'explain' | 'impact';

// ------------------------------------------------------------------ numbers

function pct(v: number, digits = 1): string {
  const a = Math.abs(v * 100);
  const s = a >= 100 ? a.toFixed(0) : a >= 1 ? a.toFixed(digits) : a.toFixed(2);
  return `${v < 0 ? '−' : ''}${s.includes('.') ? s.replace(/0+$/, '').replace(/\.$/, '') : s}%`;
}

export function fmtUnit(v: number | null | undefined, unit: InsightUnit): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '–';
  if (unit === 'ratio') return pct(v);
  if (unit === 'percent') return `${formatNumber(Math.round(v * 10) / 10)}%`;
  if (unit === 'ms') return Math.abs(v) >= 10_000 ? `${formatNumber(Math.round(v / 100) / 10)} s` : `${formatNumber(Math.round(v))} ms`;
  if (unit === 'seconds') return `${formatNumber(Math.round(v * 10) / 10)} s`;
  return formatNumber(Math.abs(v) >= 100 ? Math.round(v) : Math.abs(v) >= 10 ? Math.round(v * 10) / 10 : v);
}

const windowText = (from: number, to: number): string => `${formatDateTime(from, false)} – ${formatDateTime(to, false)}`;

/** Open a series in Explore over a time window, with a filter that isolates a finding. */
function exploreLink(series: InsightSeries, denominator: InsightSeries | null | undefined, filter: string, from: number, to: number): string {
  const s = (key: string, x: InsightSeries): QuerySeries => ({ key, dataset: x.dataset, agg: x.agg, ...(x.field ? { field: x.field } : {}), ...(x.filter ? { filter: x.filter } : {}) });
  const query: Query = { id: 'explore', shape: 'timeseries', series: denominator ? [{ ...s('a', series) }, { ...s('b', denominator) }] : [s('a', series)], ...(filter ? { filter } : {}) };
  if (denominator) query.formulas = [{ expr: 'a / b * 100', label: 'Rate (%)' }];
  return `${encodeExplore({ query, viz: 'timeseries' })}&from=${Math.round(from)}&to=${Math.round(to)}`;
}

// ---------------------------------------------------------------- the page

export default function InsightsPage() {
  const [params, setParams] = useSearchParams();
  const tab: Tab = params.get('tab') === 'explain' ? 'explain' : params.get('tab') === 'impact' ? 'impact' : 'feed';
  const setTab = (t: Tab) =>
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        if (t === 'feed') next.delete('tab');
        else next.set('tab', t);
        return next;
      },
      { replace: true },
    );
  const examples = useAsync((signal) => getInsightExamples(signal), []);
  const [openCount, setOpenCount] = useState<number | null>(null);

  return (
    <div className="page page--insights">
      <header className="page__head">
        <div>
          <h1 className="page__title">Insights</h1>
          <p className="page__sub">What is unusual right now, why a number moved, and whether one thing goes together with another</p>
        </div>
        <div className="page__actions">
          <Segmented
            ariaLabel="Section"
            value={tab}
            onChange={setTab}
            options={[
              { value: 'feed', label: openCount ? `What is unusual ${openCount}` : 'What is unusual' },
              { value: 'explain', label: 'Explain a change' },
              { value: 'impact', label: 'Impact' },
            ]}
          />
        </div>
      </header>
      {tab === 'feed' && <Feed onCount={setOpenCount} />}
      {tab === 'explain' && <ExplainTool examples={examples.data} />}
      {tab === 'impact' && <ImpactTool examples={examples.data} />}
    </div>
  );
}

// ------------------------------------------------------------------ the feed

const SEVERITY_WORD: Record<Finding['severity'], string> = { critical: 'Needs attention', warning: 'Worth a look', info: 'For your information' };
const GROUP_WORD: Record<string, string> = { web: 'Website', events: 'Events', services: 'Services', logs: 'Logs', uptime: 'Uptime', hosts: 'Hosts', pinned: 'Pinned' };

/** The recent values as a line over the shaded range that was expected at each point. */
function BandSpark({ spark, unit, tone }: { spark: NonNullable<Finding['spark']>; unit: InsightUnit; tone: string }) {
  const W = 320;
  const H = 64;
  const n = spark.values.length;
  const all = [...spark.values, ...spark.high, ...spark.low].filter((v): v is number => v !== null && Number.isFinite(v));
  if (n < 2 || !all.length) return null;
  const max = Math.max(...all);
  const min = Math.min(0, ...all);
  const span = max - min || 1;
  const x = (i: number) => (i / (n - 1)) * W;
  const y = (v: number) => H - 3 - ((v - min) / span) * (H - 8);
  // the band: contiguous runs of points that have a baseline
  const bands: string[] = [];
  let run: number[] = [];
  const flush = () => {
    if (run.length > 1) {
      const up = run.map((i, k) => `${k ? 'L' : 'M'}${x(i).toFixed(1)} ${y(spark.high[i] as number).toFixed(1)}`).join('');
      const down = [...run].reverse().map((i) => `L${x(i).toFixed(1)} ${y(spark.low[i] as number).toFixed(1)}`).join('');
      bands.push(`${up}${down}Z`);
    }
    run = [];
  };
  for (let i = 0; i < n; i++) {
    if (spark.low[i] !== null && spark.high[i] !== null) run.push(i);
    else flush();
  }
  flush();
  const lines: string[] = [];
  let seg: string[] = [];
  spark.values.forEach((v, i) => {
    if (v === null) {
      if (seg.length > 1) lines.push(seg.join(''));
      seg = [];
    } else seg.push(`${seg.length ? 'L' : 'M'}${x(i).toFixed(1)} ${y(v).toFixed(1)}`);
  });
  if (seg.length > 1) lines.push(seg.join(''));
  const last = spark.values[n - 1];
  const title = `${spark.step >= DAY ? 'Daily' : 'Hourly'} values, ${formatDateTime(spark.times[0], false)} – ${formatDateTime(spark.times[n - 1] + spark.step, false)}. Shaded: the range expected at each point. Latest: ${fmtUnit(last, unit)}.`;
  return (
    <div className="ins-spark">
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" role="img" aria-label={title}>
        <title>{title}</title>
        {bands.map((d, i) => <path key={i} d={d} className="ins-spark__band" />)}
        {lines.map((d, i) => <path key={i} d={d} className="ins-spark__line" vectorEffect="non-scaling-stroke" />)}
      </svg>
      {/* the latest point, drawn outside the stretched drawing so it stays round */}
      {last !== null && <span className={`ins-spark__dot ins-spark__dot--${tone}`} style={{ top: `${(y(last) / H) * 100}%` }} />}
    </div>
  );
}

function Feed({ onCount }: { onCount: (n: number | null) => void }) {
  const [status, setStatus] = useState<'open' | 'resolved' | 'dismissed'>('open');
  const feed = usePoll((signal) => listFindings({ status, limit: 100 }, signal), 30_000, [status]);
  const canEdit = useCan('editor');
  const [settings, setSettings] = useState(false);
  const [alertFor, setAlertFor] = useState<FindingAlert | null>(null);
  const [alertForm, setAlertForm] = useState<AlertRuleInput | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [created, setCreated] = useState<{ id: string; name: string } | null>(null);
  const counts = feed.data?.counts;
  useEffect(() => onCount(counts ? counts.open : null), [counts?.open]); // eslint-disable-line react-hooks/exhaustive-deps

  const act = async (what: string, fn: () => Promise<unknown>) => {
    setBusy(what);
    setError(null);
    try {
      await fn();
      feed.reload();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };
  const st = feed.data?.status;

  return (
    <>
      <section className="panel ins-bar">
        <Segmented
          ariaLabel="Which findings"
          size="sm"
          value={status}
          onChange={setStatus}
          options={[
            { value: 'open', label: counts ? `Open ${counts.open}` : 'Open' },
            { value: 'resolved', label: counts ? `Back to normal ${counts.resolved}` : 'Back to normal' },
            { value: 'dismissed', label: counts ? `Dismissed ${counts.dismissed}` : 'Dismissed' },
          ]}
        />
        <span className="ins-bar__text">
          {!st ? '' : !st.enabled ? 'The feed is switched off.' : st.last_scan ? (
            <>Watching {st.watched} series · last looked {formatAgo(st.last_scan)} ({st.queries} questions, {Math.round(st.scan_ms)} ms) · looks again at {new Date(st.next_scan).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' })}</>
          ) : 'The first look happens a few seconds after the server starts.'}
        </span>
        <span className="ana-head-spacer" />
        {canEdit && <button type="button" className="btn btn--sm" disabled={busy !== null} onClick={() => act('scan', scanInsights)}><Icon name="refresh" size={13} /> Look now</button>}
        <button type="button" className="btn btn--sm" onClick={() => setSettings(true)}><Icon name="settings" size={13} /> What is watched</button>
      </section>
      {error && <ErrorStrip message={error} />}
      {created && <p className="ins-note">Alert created: <Link to={`/alerts/${encodeURIComponent(created.id)}`}>{created.name}</Link></p>}
      {st?.errors.length ? <ErrorStrip message={`Some series could not be read: ${st.errors[0]}`} /> : null}

      {!feed.data ? (
        <section className="panel ana-state">{feed.error ? <ErrorState message={feed.error} onRetry={feed.reload} /> : <Loading label="Loading findings" />}</section>
      ) : feed.data.findings.length === 0 ? (
        <section className="panel ana-state">
          {status !== 'open' ? (
            <Empty title={status === 'resolved' ? 'Nothing has come back to normal yet' : 'Nothing dismissed'} hint="Findings are kept for 90 days." />
          ) : st?.learning ? (
            <Empty title="Still learning what is normal" hint="A value is compared with the same hour on earlier days and weeks. That needs at least three days of data; until then nothing is flagged." />
          ) : (
            <Empty
              title="Nothing unusual right now"
              hint={<>Every watched series is inside its usual range for this hour of the week. The feed looks again a couple of minutes after each full hour. To ask about a number yourself, use <b>Explain a change</b>.</>}
            />
          )}
        </section>
      ) : (
        <div className="ins-feed">
          {feed.data.findings.map((f) => (
            <FindingCard
              key={f.id}
              f={f}
              canEdit={canEdit}
              busy={busy !== null}
              onDismiss={() => act('dismiss', () => dismissFinding(f.id))}
              onAlert={() => act('alert', async () => setAlertFor(await getFindingAlert(f.id)))}
              onMute={() => act('mute', async () => {
                const cur = await getInsightSettings();
                await putInsightSettings({ muted: [...new Set([...cur.settings.muted, f.series_key])] });
                await dismissFinding(f.id);
              })}
            />
          ))}
        </div>
      )}

      {alertFor && (
        <Modal
          title="Turn this finding into an alert"
          size="sm"
          onClose={() => setAlertFor(null)}
          footer={(
            <>
              <button type="button" className="btn" onClick={() => setAlertFor(null)}>Cancel</button>
              <button type="button" className="btn btn--primary" onClick={() => { setAlertForm(alertFor.rule); setAlertFor(null); }}>Continue to the alert form</button>
            </>
          )}
        >
          <p className="ins-modal-text">Nothing is created yet. The next step opens the alert form filled in from this finding, where you can change it, preview it against your history, pick who is told, and save.</p>
          <p className="ins-modal-text"><b>{alertFor.rule.name}</b> fires when the value is {alertFor.rule.condition.op === 'below' ? 'below' : 'above'} {formatNumber(alertFor.rule.condition.threshold)}, looking at the last {alertFor.rule.window_s >= 86_400 ? 'day' : alertFor.rule.window_s >= 3600 ? 'hour' : `${Math.round(alertFor.rule.window_s / 60)} minutes`}.</p>
          <p className="ins-modal-text is-dim">{alertFor.note}</p>
        </Modal>
      )}
      {alertForm && (
        <AlertForm
          initial={alertForm}
          onClose={() => setAlertForm(null)}
          onSaved={(r) => {
            setAlertForm(null);
            setCreated({ id: r.id, name: r.name });
          }}
        />
      )}
      {settings && <SettingsModal canEdit={canEdit} onClose={() => { setSettings(false); feed.reload(); }} />}
    </>
  );
}

function FindingCard({ f, canEdit, busy, onDismiss, onAlert, onMute }: { f: Finding; canEdit: boolean; busy: boolean; onDismiss: () => void; onAlert: () => void; onMute: () => void }) {
  const tone = f.status !== 'open' ? 'off' : f.severity === 'critical' ? 'crit' : f.severity === 'warning' ? 'warn' : 'info';
  // with all projects on screen, say which project a finding is about
  const allProjects = useScope((s) => !s.project && !s.pin);
  const hasBucket = f.bucket > 0;
  const back = f.basis === 'hour_of_week' || f.basis === 'weekday' ? 7 * DAY : DAY;
  // Explore shows a few periods around the bucket, so the odd one stands out
  const pad = f.grain === 'day' ? 14 * DAY : 2 * DAY;
  const explore = (filter: string) => exploreLink(f.series, f.denominator, filter, hasBucket ? f.bucket_end - pad : Date.now() - 14 * DAY, hasBucket ? Math.min(Date.now(), f.bucket_end + (f.grain === 'day' ? DAY : 6 * HOUR)) : Date.now());
  const explainHref = hasBucket
    ? explainLink({ query: toQuery(f.series, f.denominator), win: { from: f.bucket, to: f.bucket_end }, compare: back === DAY ? 'day' : 'week', label: f.label })
    : null;
  const why = f.explain?.findings ?? [];
  const maxShare = Math.max(0.0001, ...why.map((w) => Math.abs(w.share ?? 0)));
  const menu: MenuItem[] = [
    { label: 'Dismiss', icon: 'x', onSelect: onDismiss, hint: 'Hide until it has been back to normal' },
    { label: 'Stop watching this series', icon: 'bellOff', onSelect: onMute, divider: true },
  ];
  return (
    <article className={`panel ins-card ins-card--${tone}`}>
      <div className="ins-card__main">
        <div className="ins-card__top">
          <span className={`ins-sev ins-sev--${tone}`}>{f.status === 'resolved' ? 'Back to normal' : f.status === 'dismissed' ? 'Dismissed' : SEVERITY_WORD[f.severity]}</span>
          {allProjects && f.project && <ProjectTag project={f.project} title={`This finding is about the project ${f.project}`} />}
          <span className="ins-card__meta">
            {GROUP_WORD[f.group] ?? f.group}
            {f.kind === 'forecast' ? ' · forecast' : f.grain === 'day' ? ' · judged by the day' : ' · judged by the hour'}
            {f.status === 'open' && f.buckets > 1 ? ` · ${f.buckets} ${f.grain === 'day' ? 'days' : 'hours'} in a row` : ''}
            {' · '}{f.status === 'resolved' && f.resolved_at ? `ended ${formatAgo(f.resolved_at)}` : `first seen ${formatAgo(f.started_at)}`}
          </span>
        </div>
        <p className="ins-card__sentence">{f.sentence}</p>
        {hasBucket && <p className="ins-card__when">{f.grain === 'day' ? formatDateTime(f.bucket, false).replace(/,? \d{1,2}:\d{2}.*$/, '') : windowText(f.bucket, f.bucket_end)}</p>}
        {why.length > 0 && (
          <div className="ins-why">
            <h3 className="ins-why__title">Where it moved <span className="is-dim">· compared with {f.explain?.compared_with}</span></h3>
            {why.map((w, i) => (
              <Link key={i} className="ins-why__row" to={explore(w.filter)} title="Open these rows in Explore">
                <span className="ins-why__bar"><span className={`ins-why__fill${(w.share ?? 0) < 0 ? ' is-against' : ''}`} style={{ width: `${Math.max(3, (Math.abs(w.share ?? 0) / maxShare) * 100)}%` }} /></span>
                <span className="ins-why__text">{w.sentence}</span>
              </Link>
            ))}
          </div>
        )}
        {f.explain?.limitation && why.length > 0 && <p className="ins-card__when">{f.explain.limitation}</p>}
        <div className="ins-card__actions">
          <Link className="btn btn--sm" to={explore('')}><Icon name="explore" size={13} /> Open in Explore</Link>
          {explainHref && <Link className="btn btn--sm" to={explainHref}><Icon name="search" size={13} /> Explain</Link>}
          {canEdit && <button type="button" className="btn btn--sm" disabled={busy} onClick={onAlert}><Icon name="bell" size={13} /> Create alert</button>}
          {canEdit && f.status === 'open' && <button type="button" className="btn btn--sm btn--ghost" disabled={busy} onClick={onDismiss}>Dismiss</button>}
          {canEdit && f.status === 'open' && (
            <Menu items={menu} trigger={({ toggle, open }) => <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={toggle} aria-label="More"><Icon name="more" size={15} /></button>} />
          )}
        </div>
      </div>
      <div className="ins-card__side">
        {f.spark ? <BandSpark spark={f.spark} unit={f.unit} tone={tone} /> : f.forecast ? (
          <div className="ins-forecast">
            <div className="ins-forecast__track"><span className="ins-forecast__fill" style={{ width: `${Math.min(100, f.forecast.current)}%` }} /></div>
            <div className="ins-forecast__nums"><b>{formatNumber(f.forecast.current)}%</b> full · +{formatNumber(f.forecast.per_day)} a day · <b>{formatNumber(Math.round(f.forecast.days_left))} days</b> left</div>
          </div>
        ) : null}
        {f.expected && f.value !== null && (
          <div className="ins-card__nums">
            <span><b>{fmtUnit(f.value, f.unit)}</b> now</span>
            <span>{fmtUnit(f.unit === 'plain' ? Math.round(f.expected.low) : f.expected.low, f.unit)} – {fmtUnit(f.unit === 'plain' ? Math.round(f.expected.high) : f.expected.high, f.unit)} expected</span>
          </div>
        )}
      </div>
    </article>
  );
}

function SettingsModal({ canEdit, onClose }: { canEdit: boolean; onClose: () => void }) {
  const cur = useAsync((signal) => getInsightSettings(signal), []);
  const [draft, setDraft] = useState<InsightSettings | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    if (cur.data && !draft) setDraft(cur.data.settings);
  }, [cur.data]); // eslint-disable-line react-hooks/exhaustive-deps
  const set = (patch: Partial<InsightSettings>) => setDraft((d) => (d ? { ...d, ...patch } : d));
  const save = async () => {
    if (!draft) return;
    setBusy(true);
    try {
      await putInsightSettings(draft);
      onClose();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const groups: [keyof InsightSettings, string, string][] = [
    ['web', 'Website', 'visitors, pageviews, sessions, bounce rate'],
    ['events', 'Events', 'the count of each of your 20 most frequent events, and JavaScript errors'],
    ['services', 'Services', 'requests, error rate and p95 latency of each service'],
    ['logs', 'Logs', 'error log lines of each service'],
    ['uptime', 'Uptime', 'availability and response time of each monitor'],
    ['hosts', 'Hosts', 'CPU and memory of each host, and how soon each disk fills up'],
  ];
  return (
    <Modal
      title="What is watched"
      onClose={onClose}
      footer={canEdit ? (
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !draft} onClick={save}>Save</button>
        </>
      ) : undefined}
    >
      {!draft ? (cur.error ? <ErrorState message={cur.error} onRetry={cur.reload} /> : <Loading />) : (
        <fieldset className="ins-settings" disabled={!canEdit}>
          {error && <ErrorStrip message={error} />}
          <p className="ins-modal-text">Once an hour each series is compared with the same hour of the week over the previous weeks. A value far outside that range becomes a finding; it is one finding for as long as it lasts.</p>
          <Toggle checked={draft.enabled} onChange={(v) => set({ enabled: v })} label="Look for unusual values" />
          <div className="ins-settings__row">
            <span className="field__label">How far outside the usual range</span>
            <Segmented ariaLabel="Sensitivity" size="sm" value={draft.sensitivity} onChange={(v) => set({ sensitivity: v })} options={[{ value: 'low', label: 'Far (fewer findings)' }, { value: 'medium', label: 'Normal' }, { value: 'high', label: 'Slightly (more findings)' }]} />
          </div>
          <div className="ins-settings__row">
            <span className="field__label">Ignore counts below</span>
            <input className="input ins-num" type="number" min={1} value={draft.min_volume} onChange={(e) => set({ min_volume: Number(e.target.value) || 1 })} aria-label="Minimum count" />
            <span className="is-dim">per hour (series smaller than this are judged by the day)</span>
          </div>
          <div className="ins-settings__row">
            <span className="field__label">Warn when a disk fills within</span>
            <input className="input ins-num" type="number" min={1} value={draft.disk_days} onChange={(e) => set({ disk_days: Number(e.target.value) || 30 })} aria-label="Days" />
            <span className="is-dim">days</span>
          </div>
          <h3 className="ins-settings__h">Series</h3>
          {groups.map(([k, label, what]) => (
            <div key={k} className="ins-settings__group">
              <Toggle checked={draft[k] as boolean} onChange={(v) => set({ [k]: v } as Partial<InsightSettings>)} label={label} />
              <span className="is-dim">{what}</span>
            </div>
          ))}
          {draft.pinned.length > 0 && <h3 className="ins-settings__h">Pinned by you</h3>}
          {draft.pinned.map((p) => (
            <div key={p.id ?? p.label} className="ins-settings__group">
              <span>{p.label}</span>
              <span className="is-dim mono">{p.series.agg} of {p.series.dataset}{p.series.filter ? ` · ${p.series.filter}` : ''}</span>
              <button type="button" className="btn btn--sm btn--ghost" onClick={() => set({ pinned: draft.pinned.filter((x) => x !== p) })}>Unpin</button>
            </div>
          ))}
          {draft.muted.length > 0 && <h3 className="ins-settings__h">Not watched</h3>}
          {draft.muted.map((m) => (
            <div key={m} className="ins-settings__group">
              <span>{cur.data?.series?.find((s) => s.key === m)?.label ?? m}</span>
              <button type="button" className="btn btn--sm btn--ghost" onClick={() => set({ muted: draft.muted.filter((x) => x !== m) })}>Watch again</button>
            </div>
          ))}
          <p className="ins-modal-text is-dim">To watch any other number, open it in <b>Explain a change</b> and choose "Watch this".</p>
        </fieldset>
      )}
    </Modal>
  );
}

// --------------------------------------------------------- explain a change

function parseExplain(raw: unknown): ExplainState | null {
  const s = raw as Partial<ExplainState> | null;
  if (!s || typeof s !== 'object' || !s.query || !Array.isArray(s.query.series) || !s.query.series.length) return null;
  const win = typeof s.win === 'string' && s.win in PRESET_MS ? s.win : s.win && typeof s.win === 'object' && Number.isFinite(s.win.from) && Number.isFinite(s.win.to) ? s.win : '7d';
  return { query: { ...s.query, id: 'x', shape: 'scalar' }, win, compare: s.compare === 'week' || s.compare === 'day' ? s.compare : 'previous', label: typeof s.label === 'string' ? s.label : undefined, deep: s.deep === true };
}

interface ExplainExample {
  q: string;
  series: InsightSeries;
  denominator?: InsightSeries;
  win: Preset;
  compare?: ExplainState['compare'];
  label?: string;
  needs?: 'events' | 'requests' | 'logs';
}

const ev = (agg: string, filter = '', field?: string): InsightSeries => ({ dataset: 'events', agg, ...(field ? { field } : {}), ...(filter ? { filter } : {}) });
const EXPLAIN_EXAMPLES: ExplainExample[] = [
  { q: 'Why did visitors change this week?', series: ev('uniq'), win: '7d' },
  { q: 'Why did pageviews change today?', series: ev('count', 'name:pageview'), win: '24h' },
  { q: 'Why is this hour different from the same hour last week?', series: ev('count', 'name:pageview'), win: '1h', compare: 'week' },
  { q: 'Why did the bounce rate change this week?', series: { dataset: 'sessions', agg: 'avg', field: 'bounce' }, win: '7d' },
  { q: 'Why did visits get longer or shorter this week?', series: { dataset: 'sessions', agg: 'avg', field: 'duration_ms' }, win: '7d' },
  { q: 'Why did JavaScript errors change today?', series: ev('count', 'name:js_error'), win: '24h' },
  { q: 'Why did page load time (LCP) change this week?', series: ev('avg', 'name:web_vital props.metric:LCP', 'value'), win: '7d', label: 'Largest contentful paint' },
  { q: 'Why did errors go up in the last hour?', series: { dataset: 'requests', agg: 'count', filter: 'status_class:5xx' }, win: '1h', label: 'Server errors', needs: 'requests' },
  { q: 'Why did the error rate change today?', series: { dataset: 'requests', agg: 'count', filter: 'status_class:5xx' }, denominator: { dataset: 'requests', agg: 'count' }, win: '24h', label: 'Error rate', needs: 'requests' },
  { q: 'Why did response time (p95) change today?', series: { dataset: 'requests', agg: 'p95', field: 'duration_ms' }, win: '24h', needs: 'requests' },
  { q: 'Why did error logs change in the last hour?', series: { dataset: 'logs', agg: 'count', filter: 'level:error' }, win: '1h', label: 'Error logs', needs: 'logs' },
];

function ExampleChips<T extends { q: string }>({ items, own, onPick, active }: { items: T[]; own: T[]; onPick: (x: T) => void; active?: string }) {
  return (
    <div className="ins-examples">
      <span className="ins-examples__label">Try</span>
      {items.map((x) => <button key={x.q} type="button" className={`tag${active === x.q ? ' is-on' : ''}`} onClick={() => onPick(x)}>{x.q}</button>)}
      {own.length > 0 && <span className="ins-examples__label ins-examples__label--own">From your data</span>}
      {own.map((x) => <button key={x.q} type="button" className={`tag${active === x.q ? ' is-on' : ''}`} onClick={() => onPick(x)}>{x.q}</button>)}
    </div>
  );
}

function ExplainTool({ examples }: { examples: InsightExamples | null }) {
  const { schema, error: schemaError, reload: reloadSchema } = useSchema();
  const [state, setState, settled] = useUrlJsonState<ExplainState>('x', parseExplain, () => ({ query: toQuery(ev('uniq')), win: '7d', compare: 'previous' }));
  const canEdit = useCan('editor');
  const [nonce, setNonce] = useState(0);
  const [pinned, setPinned] = useState<string | null>(null);
  const [picked, setPicked] = useState<string | undefined>();
  const series = settled.query.series;
  const usable = series.length >= 1 && series.length <= 2 && !!series[0].dataset;
  const key = JSON.stringify(settled);

  const request = useMemo((): ExplainRequest | null => {
    if (!usable) return null;
    const s = (x: QuerySeries): InsightSeries => ({ dataset: x.dataset, agg: x.agg, field: x.field, filter: x.filter });
    const now = Date.now();
    const win = typeof settled.win === 'string' ? { from: now - PRESET_MS[settled.win], to: now } : settled.win;
    return { series: s(series[0]), denominator: series[1] ? s(series[1]) : null, filter: settled.query.filter, from: win.from, to: win.to, compare: settled.compare, label: settled.label || series[0].label, ...(settled.deep ? { depth: 2 } : {}) };
  }, [key, nonce]); // eslint-disable-line react-hooks/exhaustive-deps
  const res = useAsync<ExplainResponse | null>((signal) => (request ? postExplain(request, signal) : Promise.resolve(null)), [request]);

  const own: ExplainExample[] = (examples?.events ?? []).slice(0, 4).map((e) => ({ q: `Why did ${e.name} change this week?`, series: ev('count', `name:${e.name}`), win: '7d' as Preset }));
  const available = EXPLAIN_EXAMPLES.filter((x) => !examples || !x.needs || (x.needs === 'requests' ? examples.services.length > 0 : x.needs === 'logs' ? examples.log_services.length > 0 : true));
  const pick = (x: ExplainExample) => {
    setPicked(x.q);
    setPinned(null);
    setState({ query: toQuery(x.series, x.denominator), win: x.win, compare: x.compare ?? 'previous', label: x.label });
  };
  const pin = async () => {
    if (!res.data || !request) return;
    try {
      const cur = await getInsightSettings();
      await putInsightSettings({ pinned: [...cur.settings.pinned, { label: res.data.metric.label, series: request.series, denominator: request.denominator ?? null }] });
      setPinned('This number is now watched: the feed will say when it is unusual.');
    } catch (e) {
      setPinned(errorMessage(e));
    }
  };

  if (!schema) return <section className="panel ana-state">{schemaError ? <ErrorState message={schemaError} onRetry={reloadSchema} /> : <Loading />}</section>;
  const r = res.data;
  return (
    <>
      <section className="panel panel--pad ins-form">
        <ExampleChips items={available} own={own} onPick={pick} active={picked} />
        <QueryBuilder schema={schema} value={state.query} onChange={(query) => { setPicked(undefined); setState((s) => ({ ...s, query, label: undefined })); }} features={{ groupBy: false, limit: false, compare: false }} />
        {state.query.series.length > 2 && <p className="ins-hint ins-hint--warn">One number at a time: with one series that series is explained, with two the first divided by the second (a rate). Remove the others.</p>}
        {state.query.series.length === 2 && <p className="ins-hint">Two series: the first divided by the second is explained, as a rate.</p>}
        <div className="ins-form__row">
          <span className="field__label">Look at</span>
          {typeof state.win === 'string' ? (
            <Segmented ariaLabel="Window" size="sm" value={state.win} onChange={(win) => setState((s) => ({ ...s, win }))} options={[{ value: '1h', label: 'Last hour' }, { value: '24h', label: '24 hours' }, { value: '7d', label: '7 days' }, { value: '30d', label: '30 days' }]} />
          ) : (
            <span className="ins-fixed">{windowText(state.win.from, state.win.to)} <button type="button" className="btn btn--sm btn--ghost" onClick={() => setState((s) => ({ ...s, win: '24h' }))}>Change</button></span>
          )}
          <span className="field__label">compared with</span>
          <Segmented ariaLabel="Compared with" size="sm" value={state.compare} onChange={(compare) => setState((s) => ({ ...s, compare }))} options={[{ value: 'previous', label: 'The period before' }, { value: 'day', label: 'A day earlier' }, { value: 'week', label: 'A week earlier' }]} />
          <span className="ana-head-spacer" />
          <button type="button" className="btn btn--sm" onClick={() => setNonce((n) => n + 1)}><Icon name="refresh" size={13} /> Ask again</button>
        </div>
      </section>

      {!usable ? null : !r ? (
        <section className="panel ana-state">{res.error ? <ErrorState message={res.error} onRetry={res.reload} /> : <Loading label="Working it out" />}</section>
      ) : (
        <section className={`panel panel--pad ins-result${res.loading ? ' is-loading' : ''}`}>
          {res.error && <ErrorStrip message={res.error} onRetry={res.reload} />}
          <div className="ins-result__head">
            <div>
              <h2 className={`ins-headline ins-headline--${r.change.direction}`}>{r.headline}</h2>
              <p className="ins-result__windows">{windowText(r.current.from, r.current.to)} <span className="is-dim">compared with {r.compared_with}: {windowText(r.previous.from, r.previous.to)}</span></p>
            </div>
            <span className="ana-head-spacer" />
            <LatencyBadge ms={r.meta.ms} source={r.meta.rollup_backed ? 'rollups' : 'raw rows'} />
            <Link className="btn btn--sm" to={exploreLink(r.metric.series, r.metric.denominator, r.metric.filter ?? '', r.previous.from, r.current.to)}><Icon name="explore" size={13} /> Open in Explore</Link>
            {canEdit && <button type="button" className="btn btn--sm" onClick={pin} title="Add this number to the feed of unusual things"><Icon name="eye" size={13} /> Watch this</button>}
          </div>
          {pinned && <p className="ins-note">{pinned}</p>}
          {r.limitation && <p className="ins-hint">{r.limitation}</p>}
          {r.findings.length === 0 ? <p className="ins-summary">{r.summary}</p> : (
            <>
              {r.findings[0].score < 0.15 && r.metric.mode !== 'movers' && <p className="ins-summary">{r.summary}</p>}
              <ol className="ins-findings">
                {r.findings.map((f) => <FindingRow key={f.rank} f={f} r={r} />)}
              </ol>
            </>
          )}
          <p className="ins-meta">
            {r.meta.statements} small questions, answered {r.meta.rollup_backed ? 'from rollups' : `partly from raw rows (${r.meta.sources.raw} of them)`}.
            {r.meta.looked_inside.length > 0 && <> Looked inside {r.meta.looked_inside.join(' and ')} for a narrower explanation.</>}
            {(r.meta.skipped_dimensions.length > 0 || r.meta.skipped_raw) && !state.deep && (
              <> Not looked at, because it means reading raw rows: {r.meta.skipped_dimensions.length ? r.meta.skipped_dimensions.join(', ') : 'combinations of two dimensions'}. <button type="button" className="ins-linkbtn" onClick={() => setState((s) => ({ ...s, deep: true }))}>Look deeper (slower)</button></>
            )}
          </p>
          <details className="ins-dims">
            <summary>Every dimension looked at ({r.dimensions.length})</summary>
            <div className="ins-dims__grid">
              {r.dimensions.map((d) => <DimensionTable key={d.dim} d={d} r={r} />)}
            </div>
          </details>
        </section>
      )}
    </>
  );
}

function FindingRow({ f, r }: { f: ExplainFinding; r: ExplainResponse }) {
  const unit = r.metric.unit;
  const share = f.share;
  const width = share === null ? Math.min(100, f.score * 50) : Math.min(100, Math.abs(share) * 100);
  const against = share !== null && share < 0;
  const href = exploreLink(r.metric.series, r.metric.denominator, [r.metric.filter ?? '', f.filter].filter(Boolean).join(' '), r.previous.from, r.current.to);
  return (
    <li className="ins-finding">
      <Link to={href} className="ins-finding__link" title="Open these rows in Explore">
        <span className="ins-finding__rank">{f.rank}</span>
        <span className="ins-finding__body">
          <span className="ins-finding__sentence">{f.sentence}</span>
          <span className="ins-finding__bar" aria-hidden="true">
            <span className={`ins-finding__fill${against ? ' is-against' : ''}${r.change.direction === 'down' && !against ? ' is-down' : ''}`} style={{ width: `${Math.max(2, width)}%` }} />
          </span>
          <span className="ins-finding__nums">
            {share !== null && <b>{against ? 'against the change' : `${pct(share, 0)} of the change`}</b>}
            <span>{fmtUnit(f.previous, unit)} → {fmtUnit(f.current, unit)}</span>
            {f.relative_change !== null && <span className={f.relative_change < 0 ? 'is-neg' : 'is-pos'}>{f.relative_change > 0 ? '+' : ''}{pct(f.relative_change, 0)}</span>}
            <code className="ins-finding__filter">{f.filter}</code>
          </span>
          {f.also.map((a, i) => <span key={i} className="ins-finding__also">{a.note}</span>)}
        </span>
        <Icon name="chevronRight" size={14} className="ins-finding__go" />
      </Link>
    </li>
  );
}

function DimensionTable({ d, r }: { d: ExplainResponse['dimensions'][number]; r: ExplainResponse }) {
  const max = Math.max(1e-12, ...d.values.map((v) => Math.abs(v.contribution)));
  return (
    <div className="ins-dim">
      <h4 className="ins-dim__title">{d.label}{d.coverage !== null && d.coverage > 1.05 && <span className="is-dim" title="A visitor can be counted under more than one value here, so the parts add up to more than the total"> · values overlap</span>}</h4>
      {d.values.length === 0 && <p className="is-dim">No values.</p>}
      {d.values.map((v) => (
        <Link key={v.value} className="ins-dim__row" to={exploreLink(r.metric.series, r.metric.denominator, [r.metric.filter ?? '', v.filter].filter(Boolean).join(' '), r.previous.from, r.current.to)}>
          <span className="ins-dim__name" title={v.value}>{v.value || '(none)'}</span>
          <span className="ins-dim__bar"><span className={`ins-dim__fill${v.contribution < 0 ? ' is-neg' : ''}`} style={{ width: `${(Math.abs(v.contribution) / max) * 100}%` }} /></span>
          <span className="ins-dim__nums">{fmtUnit(v.previous, r.metric.unit)} → {fmtUnit(v.current, r.metric.unit)}</span>
        </Link>
      ))}
    </div>
  );
}

// ------------------------------------------------------------------- impact

type ExposureKind = 'event' | 'session' | 'slow' | 'errors' | 'logs';
type OutcomeKind = 'event' | 'bounce' | 'duration' | 'pageviews';

interface ImpactState {
  actor: 'session' | 'visitor' | 'user';
  ek: ExposureKind;
  ef: string;
  el?: string;
  thr?: number;
  svc?: string;
  ok: OutcomeKind;
  of: string;
  ol?: string;
  range: '24h' | '7d' | '30d';
  breakdown: string;
  filter: string;
  after?: boolean;
}

const IMPACT_DEFAULT: ImpactState = { actor: 'session', ek: 'event', ef: 'name:js_error', el: 'hit a JavaScript error', ok: 'bounce', of: '', range: '7d', breakdown: '', filter: '' };

function parseImpact(raw: unknown): ImpactState | null {
  const s = raw as Partial<ImpactState> | null;
  if (!s || typeof s !== 'object' || typeof s.ek !== 'string' || typeof s.ok !== 'string') return null;
  return { ...IMPACT_DEFAULT, ...s } as ImpactState;
}

interface ImpactExample {
  q: string;
  s: Partial<ImpactState>;
  needs?: 'requests';
}

const IMPACT_EXAMPLES: ImpactExample[] = [
  { q: 'Do visitors who hit a JavaScript error bounce more?', s: { ek: 'event', ef: 'name:js_error', el: 'hit a JavaScript error', ok: 'bounce' } },
  { q: 'Do visits with a JavaScript error view fewer pages?', s: { ek: 'event', ef: 'name:js_error', el: 'hit a JavaScript error', ok: 'pageviews' } },
  { q: 'Do slow pages (LCP over 4 s) end visits sooner?', s: { ek: 'event', ef: 'name:web_vital props.metric:LCP value:>4000', el: 'had a page that took over 4 s to show', ok: 'duration' } },
  { q: 'Do mobile visitors bounce differently?', s: { ek: 'session', ef: 'device:mobile', el: 'are on a phone', ok: 'bounce' } },
  { q: 'Do visitors from search stay longer?', s: { ek: 'session', ef: 'channel:organic', el: 'came from a search engine', ok: 'duration' } },
  { q: 'Do visits that start on the home page view more pages?', s: { ek: 'session', ef: 'entry_path:/', el: 'started on the home page', ok: 'pageviews' } },
  { q: 'Do visitors who follow an outbound link stay longer first?', s: { ek: 'event', ef: 'name:outbound', el: 'followed a link to another website', ok: 'duration' } },
  { q: 'Do paid-campaign visits bounce more?', s: { ek: 'session', ef: 'channel:paid', el: 'came from a paid campaign', ok: 'bounce' } },
  { q: 'Do visits bounce more while the server is slow (p95 over 1 s)?', s: { ek: 'slow', thr: 1000, svc: '', ok: 'bounce', ef: '' }, needs: 'requests' },
  { q: 'Do visits bounce more while requests are failing (over 2%)?', s: { ek: 'errors', thr: 2, svc: '', ok: 'bounce', ef: '' }, needs: 'requests' },
];

const OUTCOME_WORD: Record<OutcomeKind, string> = { event: 'do this', bounce: 'bounce', duration: 'stay as long', pageviews: 'view as many pages' };
const DIM_OPTIONS = ['', 'device', 'country', 'source', 'channel', 'browser', 'os', 'entry_path'];

function impactRequest(s: ImpactState): ImpactRequest {
  const to = Date.now();
  const from = to - (s.range === '24h' ? DAY : s.range === '30d' ? 30 * DAY : 7 * DAY);
  const svc = s.svc ? `service:${s.svc}` : '';
  const exposure: ImpactRequest['exposure'] =
    s.ek === 'slow' ? { series: { dataset: 'requests', agg: 'p95', field: 'duration_ms', filter: svc }, op: 'above', threshold: s.thr ?? 1000, label: `${s.svc || 'the server'} was slow (p95 over ${formatNumber(s.thr ?? 1000)} ms)` }
    : s.ek === 'errors' ? { series: { dataset: 'requests', agg: 'count', filter: [svc, 'status_class:5xx'].filter(Boolean).join(' ') }, denominator: { dataset: 'requests', agg: 'count', filter: svc }, op: 'above', threshold: (s.thr ?? 2) / 100, label: `more than ${formatNumber(s.thr ?? 2)}% of requests${s.svc ? ` to ${s.svc}` : ''} were failing` }
    : { dataset: s.ek === 'session' ? 'sessions' : s.ek === 'logs' ? 'logs' : 'events', filter: s.ef, label: s.el };
  const time = s.ek === 'slow' || s.ek === 'errors';
  return {
    from, to,
    actor: time || s.ek === 'session' || s.ok !== 'event' ? 'session' : s.actor,
    exposure,
    outcome: s.ok === 'event' ? { filter: s.of, label: s.ol } : { measure: s.ok },
    filter: s.filter || undefined,
    breakdown: s.breakdown || undefined,
    order: s.after && s.ek === 'event' && s.ok === 'event' ? 'after' : undefined,
  };
}

function ImpactTool({ examples }: { examples: InsightExamples | null }) {
  const { schema } = useSchema();
  const [state, setState] = useUrlJsonState<ImpactState>('i', parseImpact, () => IMPACT_DEFAULT);
  const [asked, setAsked] = useState<ImpactState | null>(() => state);
  const [picked, setPicked] = useState<string | undefined>();
  const res = useAsync<ImpactResponse | null>((signal) => (asked ? postImpact(impactRequest(asked), signal) : Promise.resolve(null)), [asked]);
  const set = (patch: Partial<ImpactState>) => {
    setPicked(undefined);
    setState((s) => ({ ...s, ...patch }));
  };
  const pick = (x: ImpactExample) => {
    const next = { ...IMPACT_DEFAULT, el: undefined, ...x.s } as ImpactState;
    setPicked(x.q);
    setState(next);
    setAsked(next);
  };
  const own: ImpactExample[] = (examples?.events ?? []).slice(0, 3).flatMap((e, i) => {
    const o = { ok: 'event' as OutcomeKind, of: `name:${e.name}`, ol: `did ${e.name}` };
    const list: ImpactExample[] = [{ q: `Do visitors who hit a JavaScript error do ${e.name} less?`, s: { ek: 'event', ef: 'name:js_error', el: 'hit a JavaScript error', ...o } }];
    if (i === 0) list.push({ q: `Do mobile visitors do ${e.name} differently?`, s: { ek: 'session', ef: 'device:mobile', el: 'are on a phone', ...o } }, { q: `Do slow pages (LCP over 4 s) lose ${e.name}?`, s: { ek: 'event', ef: 'name:web_vital props.metric:LCP value:>4000', el: 'had a page that took over 4 s to show', ...o } });
    return list;
  });
  const available = IMPACT_EXAMPLES.filter((x) => !examples || !x.needs || examples.services.length > 0);
  const ds = (name: string) => schema?.datasets.find((d) => d.name === name) ?? null;
  const time = state.ek === 'slow' || state.ek === 'errors';
  const sessionOnly = time || state.ek === 'session' || state.ok !== 'event';
  const ready = (time || state.ef.trim() !== '') && (state.ok !== 'event' || state.of.trim() !== '');
  const r = res.data;

  return (
    <>
      <section className="panel panel--pad ins-form">
        <ExampleChips items={available} own={own} onPick={pick} active={picked} />
        <div className="ins-sentence">
          <span>Do</span>
          <select className="select" aria-label="Who" value={sessionOnly ? 'session' : state.actor} disabled={sessionOnly} onChange={(e) => set({ actor: e.target.value as ImpactState['actor'] })}>
            <option value="session">visits</option>
            <option value="visitor">visitors (per day)</option>
            {(examples?.users ?? true) && <option value="user">signed-in users</option>}
          </select>
          <span>that</span>
          <select className="select" aria-label="Kind of condition" value={state.ek} onChange={(e) => set({ ek: e.target.value as ExposureKind, ef: '', el: undefined, thr: e.target.value === 'slow' ? 1000 : e.target.value === 'errors' ? 2 : undefined })}>
            <option value="event">did or met an event</option>
            <option value="session">match (device, traffic source, entry page…)</option>
            {(examples?.services.length ?? 1) > 0 && <option value="slow">started while the server was slow</option>}
            {(examples?.services.length ?? 1) > 0 && <option value="errors">started while requests were failing</option>}
            {(examples?.joins.logs.length ?? 0) > 0 && <option value="logs">appear in log lines</option>}
          </select>
          {time ? (
            <>
              <select className="select" aria-label="Service" value={state.svc ?? ''} onChange={(e) => set({ svc: e.target.value })}>
                <option value="">any service</option>
                {(examples?.services ?? []).map((s) => <option key={s.service} value={s.service}>{s.service}</option>)}
              </select>
              <span>{state.ek === 'slow' ? 'p95 over' : 'failing more than'}</span>
              <input className="input ins-num" type="number" min={0} value={state.thr ?? ''} onChange={(e) => set({ thr: Number(e.target.value) })} aria-label="Threshold" />
              <span>{state.ek === 'slow' ? 'ms' : '% of requests'}</span>
            </>
          ) : (
            <FilterInput className="ins-sentence__filter" value={state.ef} onChange={(ef) => set({ ef, el: undefined })} dataset={ds(state.ek === 'session' ? 'sessions' : state.ek === 'logs' ? 'logs' : 'events')} placeholder={state.ek === 'session' ? 'device:mobile' : state.ek === 'logs' ? 'level:error' : 'name:js_error'} ariaLabel="Condition" />
          )}
          <select className="select" aria-label="Outcome" value={state.ok} onChange={(e) => set({ ok: e.target.value as OutcomeKind, ol: undefined })}>
            <option value="bounce">bounce</option>
            <option value="duration">stay as long</option>
            <option value="pageviews">view as many pages</option>
            <option value="event">go on to do</option>
          </select>
          {state.ok === 'event' && <FilterInput className="ins-sentence__filter" value={state.of} onChange={(of) => set({ of, ol: undefined })} dataset={ds('events')} placeholder="name:signup" ariaLabel="Outcome event" />}
          <span>{state.ok === 'event' ? 'more or less often than the others?' : `${OUTCOME_WORD[state.ok] === 'bounce' ? 'more or less' : 'differently'} than the others?`}</span>
        </div>
        <div className="ins-form__row">
          <span className="field__label">Over</span>
          <Segmented ariaLabel="Range" size="sm" value={state.range} onChange={(range) => set({ range })} options={[{ value: '24h', label: '24 hours' }, { value: '7d', label: '7 days' }, { value: '30d', label: '30 days' }]} />
          <span className="field__label">split by</span>
          <select className="select" aria-label="Split by" value={state.breakdown} onChange={(e) => set({ breakdown: e.target.value })}>
            {DIM_OPTIONS.map((d) => <option key={d} value={d}>{d === 'source' ? 'traffic source' : d ? d.replace('_', ' ') : 'nothing'}</option>)}
          </select>
          <span className="field__label">only</span>
          <FilterInput className="ins-sentence__filter" value={state.filter} onChange={(filter) => set({ filter })} dataset={ds(sessionOnly || state.actor === 'session' ? 'sessions' : 'events')} placeholder="everyone  (e.g. country:US)" ariaLabel="Only these" />
          {state.ek === 'event' && state.ok === 'event' && <Toggle checked={!!state.after} onChange={(after) => set({ after })} label="Count it only if it came afterwards" />}
          <span className="ana-head-spacer" />
          <button type="button" className="btn btn--primary" disabled={!ready} onClick={() => setAsked({ ...state })}>Compare</button>
        </div>
        {examples && state.ek !== 'logs' && (
          <p className="ins-hint">
            {time ? 'Requests do not say which visitor they belong to, so this compares minutes, not people: visits that started in minutes over the line against visits in other minutes, within the same hours of the week.' : 'Events and sessions are linked by the visit they belong to.'}
            {examples.joins.logs.length === 0 && !time ? ' Log lines could be used here too once they carry a user or session id in their attributes.' : ''}
          </p>
        )}
      </section>

      {!asked ? null : !r ? (
        <section className="panel ana-state">{res.error ? <ErrorState message={res.error} onRetry={res.reload} /> : <Loading label="Comparing" />}</section>
      ) : (
        <ImpactResult r={r} loading={res.loading} error={res.error} retry={res.reload} />
      )}
    </>
  );
}

function fmtDiff(v: number, r: ImpactResponse): string {
  const sign = v < 0 ? '−' : '+';
  return r.outcome.type === 'rate' ? `${sign}${pct(Math.abs(v)).replace('%', '')} pts` : `${sign}${fmtUnit(Math.abs(v), r.outcome.unit)}`;
}

function GroupBar({ g, label, scale, unit, noun, strong }: { g: ImpactGroup; label: ReactNode; scale: number; unit: InsightUnit; noun: string; strong?: boolean }) {
  const pos = (v: number | null) => `${Math.max(0, Math.min(100, ((v ?? 0) / scale) * 100))}%`;
  return (
    <div className={`ins-group${strong ? ' ins-group--x' : ''}`}>
      <div className="ins-group__label">{label}</div>
      <div className="ins-group__value">{fmtUnit(g.value, unit)}</div>
      <div className="ins-group__n">{formatNumber(g.n)} {noun}{unit === 'ratio' ? ` · ${formatNumber(g.outcome)} of them` : ''}</div>
      {g.value !== null && (
        <div className="ins-group__track" title={`95% interval: ${fmtUnit(g.lo, unit)} to ${fmtUnit(g.hi, unit)}`}>
          <span className="ins-group__fill" style={{ width: pos(g.value) }} />
          <span className="ins-group__ci" style={{ left: pos(g.lo), width: `calc(${pos(g.hi)} - ${pos(g.lo)})` }} />
        </div>
      )}
      {g.value !== null && <div className="ins-group__range">likely between {fmtUnit(g.lo, unit)} and {fmtUnit(g.hi, unit)}</div>}
    </div>
  );
}

function ImpactResult({ r, loading, error, retry }: { r: ImpactResponse; loading: boolean; error: string | null; retry: () => void }) {
  const unit = r.outcome.unit;
  const scale = Math.max(1e-9, r.exposed.hi ?? 0, r.control.hi ?? 0) * 1.12;
  const tone = r.verdict === 'different' ? 'yes' : r.verdict === 'no_clear_difference' ? 'no' : 'unknown';
  const verdictWord = { different: 'More than chance would explain', no_clear_difference: 'No clear difference', not_enough_data: 'Not enough data', no_exposure: 'Nothing to compare' }[r.verdict];
  return (
    <section className={`panel panel--pad ins-result${loading ? ' is-loading' : ''}`}>
      {error && <ErrorStrip message={error} onRetry={retry} />}
      <div className="ins-result__head">
        <div>
          <span className={`ins-verdict ins-verdict--${tone}`}>{verdictWord}</span>
          <h2 className="ins-headline">{r.sentence}</h2>
          <p className="ins-result__windows">{r.detail}</p>
        </div>
        <span className="ana-head-spacer" />
        <LatencyBadge ms={r.ms} source="raw rows" />
      </div>
      {r.verdict !== 'no_exposure' && (
        <div className="ins-groups">
          <GroupBar g={r.exposed} label={<>{r.noun.charAt(0).toUpperCase() + r.noun.slice(1)} that <b>{r.exposure.label}</b></>} scale={scale} unit={unit} noun={r.noun} strong />
          <GroupBar g={r.control} label="Everyone else" scale={scale} unit={unit} noun={r.noun} />
          {r.difference && (
            <div className="ins-diff">
              <div className="ins-group__label">Difference</div>
              <div className="ins-group__value">{fmtDiff(r.difference.abs, r)}</div>
              <div className="ins-group__n">{r.difference.enough ? <>95% interval {fmtDiff(r.difference.lo, r)} to {fmtDiff(r.difference.hi, r)}</> : 'too few to put an interval on'}</div>
              {r.relative !== null && r.difference.enough && <div className="ins-group__range">{pct(Math.abs(r.relative), 0)} {r.relative < 0 ? 'lower' : 'higher'} in relative terms</div>}
            </div>
          )}
        </div>
      )}
      <p className="ins-caveat"><Icon name="info" size={14} /> <span>{r.caveat}</span></p>
      {r.notes.map((n, i) => <p key={i} className="ins-hint">{n}</p>)}
      {r.time && <p className="ins-hint">{formatNumber(r.time.buckets_exposed)} of {formatNumber(r.time.buckets_judged)} {r.time.bucket_ms >= HOUR ? 'hours' : `${r.time.bucket_ms / MIN}-minute periods`} were over the line.</p>}

      {r.confounders.length > 0 && r.difference && (
        <>
          <h3 className="ins-h3">The same comparison with one thing held constant</h3>
          <table className="list ins-conf">
            <thead><tr><th>Held constant</th><th>Difference</th><th className="ins-conf__bar-h">95% interval</th><th>What that says</th></tr></thead>
            <tbody>
              <ConfRow label="Nothing (as above)" d={r.difference} r={r} note="" />
              {r.confounders.map((c) => <ConfRow key={c.dim} label={c.label} d={c.adjusted} r={r} note={c.note} />)}
            </tbody>
          </table>
        </>
      )}
      {r.breakdown && <BreakdownTable b={r.breakdown} r={r} />}
    </section>
  );
}

function ConfRow({ label, d, r, note }: { label: string; d: ImpactDimension['adjusted']; r: ImpactResponse; note: string }) {
  // one shared scale for all rows: the widest interval on either side of zero
  const all = [r.difference, ...r.confounders.map((c) => c.adjusted)].filter((x): x is NonNullable<typeof x> => !!x);
  const ext = Math.max(1e-9, ...all.map((x) => Math.max(Math.abs(x.lo), Math.abs(x.hi)))) * 1.1;
  const at = (v: number) => `${50 + (v / ext) * 50}%`;
  return (
    <tr>
      <td>{label}</td>
      <td className="is-num">{d ? fmtDiff(d.abs, r) : '–'}</td>
      <td className="ins-conf__bar">
        {d && (
          <span className="ins-ci">
            <span className="ins-ci__zero" />
            <span className="ins-ci__range" style={{ left: at(d.lo), width: `calc(${at(d.hi)} - ${at(d.lo)})` }} />
            <span className="ins-ci__dot" style={{ left: at(d.abs) }} />
          </span>
        )}
      </td>
      <td className="is-dim ins-conf__note">{note || (label.startsWith('Nothing') || !d ? '' : 'About the same as before.')}</td>
    </tr>
  );
}

function BreakdownTable({ b, r }: { b: ImpactDimension; r: ImpactResponse }) {
  const unit = r.outcome.unit;
  return (
    <>
      <h3 className="ins-h3">Split by {b.label.toLowerCase()}</h3>
      <table className="list ins-break">
        <thead><tr><th>{b.label}</th><th className="is-right">{r.exposure.label}</th><th className="is-right">Everyone else</th><th className="is-right">Difference</th><th>95% interval</th></tr></thead>
        <tbody>
          {b.groups.map((g) => (
            <tr key={g.value}>
              <td>{g.value || '(none)'}</td>
              <td className="is-num is-right">{fmtUnit(g.exposed.value, unit)} <span className="is-dim">of {formatNumber(g.exposed.n)}</span></td>
              <td className="is-num is-right">{fmtUnit(g.control.value, unit)} <span className="is-dim">of {formatNumber(g.control.n)}</span></td>
              <td className="is-num is-right">{g.difference ? fmtDiff(g.difference.abs, r) : '–'}</td>
              <td className="is-dim">{!g.difference ? '' : g.difference.enough ? `${fmtDiff(g.difference.lo, r)} to ${fmtDiff(g.difference.hi, r)}` : 'not enough data'}</td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}
