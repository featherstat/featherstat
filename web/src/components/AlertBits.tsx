// Small pieces the alert pages, the rule form and the monitor form share:
// the state badge, the channel picker, and the threshold preview chart.
import { useMemo } from 'react';
import { Link } from 'react-router-dom';
import { listChannels, previewAlert } from '../api/client';
import type { AlertPreview, AlertRuleInput, Channel } from '../api/types';
import {
  CHANNEL_ICON, CHANNEL_WORD, fmtValue, groupText, opSign, spell, STATE_HINT, STATE_WORD, stateTone, type ShownState,
} from '../lib/alerts';
import { useAsync, useDebounced } from '../lib/hooks';
import { TimeSeriesChart, type ChartMarks } from './charts/TimeSeriesChart';
import { Icon } from './Icon';
import { LatencyBadge } from './LatencyBadge';
import { ErrorState, Loading } from './States';
// The picker and the preview are also used outside the Alerts pages (the monitor form).
import '../pages/AlertsPage.css';

export function StateBadge({ state, level, muted }: { state: ShownState | 'ok' | 'pending' | 'firing' | 'no_data'; level?: string | null; muted?: boolean }) {
  const tone = stateTone(state, level);
  const word = state === 'firing' && level === 'warning' ? 'Warning' : STATE_WORD[state];
  return (
    <span className={`al-state al-state--${tone}`} title={STATE_HINT[state]}>
      <i aria-hidden="true" />
      {word}
      {muted && state === 'firing' && <Icon name="bellOff" size={12} />}
    </span>
  );
}

export interface ChannelPickerProps {
  value: string[];
  onChange: (ids: string[]) => void;
  /** Pass the list when the caller already has it; otherwise it is fetched. */
  channels?: Channel[] | null;
}

/** Pick any number of notification channels. */
export function ChannelPicker({ value, onChange, channels }: ChannelPickerProps) {
  const own = useAsync((signal) => (channels ? Promise.resolve(null) : listChannels(signal)), [channels === undefined || channels === null]);
  const list = channels ?? own.data?.channels ?? null;
  if (!list) return own.error ? <span className="field__hint">Could not load channels: {own.error}</span> : <span className="field__hint">Loading channels…</span>;
  // A channel that was deleted is still named in the rule: show it so it can be removed.
  const missing = value.filter((id) => !list.some((c) => c.id === id));
  if (list.length === 0 && missing.length === 0) {
    return (
      <span className="al-nochannels">
        No notification channels yet. <Link to="/alerts?tab=channels">Add a webhook, Slack or email channel</Link>. Until then this alert is only shown here.
      </span>
    );
  }
  const toggle = (id: string) => onChange(value.includes(id) ? value.filter((v) => v !== id) : [...value, id]);
  return (
    <div className="al-picker" role="group" aria-label="Notification channels">
      {list.map((c) => {
        const on = value.includes(c.id);
        return (
          <button key={c.id} type="button" className={`al-chan${on ? ' is-on' : ''}`} aria-pressed={on} onClick={() => toggle(c.id)} title={`${CHANNEL_WORD[c.type]}${c.enabled ? '' : ' · switched off'}`}>
            <Icon name={on ? 'check' : CHANNEL_ICON[c.type]} size={13} />
            <span>{c.name}</span>
            {!c.enabled && <em>off</em>}
          </button>
        );
      })}
      {missing.map((id) => (
        <button key={id} type="button" className="al-chan al-chan--gone is-on" onClick={() => toggle(id)} title="This channel was deleted. Click to remove it from the alert.">
          <Icon name="x" size={13} />
          <span>Deleted channel</span>
        </button>
      ))}
    </div>
  );
}

const sameRule = (r: PreviewRule) => JSON.stringify([r.query, r.condition, r.window_s, r.interval_s, r.for_s, r.no_data]);

export type PreviewRule = Pick<AlertRuleInput, 'query' | 'condition' | 'window_s' | 'interval_s' | 'for_s' | 'no_data'>;

export interface AlertPreviewChartProps {
  rule: PreviewRule;
  from: number;
  to: number;
  /** Bump to re-ask without changing the question (live refresh). */
  tick?: number;
  /** Do not ask while the rule cannot be evaluated (e.g. the threshold field is empty). */
  skip?: string | null;
  onZoom?: (from: number, to: number) => void;
  onZoomOut?: () => void;
}

/**
 * The rule's value over a past range with the threshold drawn in and the spans where
 * it would have been firing shaded (POST /api/alerts/preview).
 */
export function AlertPreviewChart({ rule, from, to, tick = 0, skip, onZoom, onZoomOut }: AlertPreviewChartProps) {
  const key = useDebounced(sameRule(rule), 350);
  const res = useAsync<AlertPreview | null>(
    (signal) => (skip ? Promise.resolve(null) : previewAlert(JSON.parse(JSON.stringify({ ...rule, name: 'preview' })) as AlertRuleInput, from, to, signal)),
    [key, from, to, tick, skip ?? ''],
  );
  const data = res.data;
  const labelOf = rule.query.formulas?.[0]?.label || rule.query.formulas?.[0]?.expr || rule.query.series[0]?.label || 'Value';

  const view = useMemo(() => {
    if (!data) return null;
    const many = data.series.length > 1 || (data.series[0] && data.series[0].group_key !== '');
    const series = data.series.map((s) => ({ id: s.group_key || 'value', name: many ? groupText(s.group) || '(none)' : labelOf, values: s.values }));
    const c = data.condition;
    const lines: NonNullable<ChartMarks['lines']> = [{ value: c.threshold, tone: 'crit', label: `alert ${opSign(c.op)} ${fmtValue(c.threshold)}` }];
    if (c.warning !== null && c.warning !== undefined) lines.push({ value: c.warning, tone: 'warn', label: `warning ${opSign(c.op)} ${fmtValue(c.warning)}` });
    // One shade per moment, the worst of any group: overlapping spans must not stack into a darker red.
    const regions: NonNullable<ChartMarks['regions']> = [];
    const rank: (0 | 1 | 2 | 3)[] = data.times.map(() => 0);
    const paint = (spans: [number, number][], r: 1 | 2 | 3) => {
      for (const [a, b] of spans) data.times.forEach((t, i) => { if (t >= a && t < b && rank[i] < r) rank[i] = r; });
    };
    for (const s of data.series) {
      paint(s.pending, 1);
      paint(s.warning ?? [], 2);
      paint(s.firing, 3);
    }
    const TONE = ['pending', 'pending', 'warn', 'crit'] as const;
    if (data.series.length > 1) {
      // Several groups: a full-height shade would cover everything as soon as any one of them fires.
      // Each group gets a thin bar in its own colour along the top instead.
      data.series.forEach((s, i) => {
        for (const [a, b] of s.pending) regions.push({ from: a, to: b, tone: 'pending', series: i });
        for (const [a, b] of s.warning ?? []) regions.push({ from: a, to: b, tone: 'warn', series: i });
        for (const [a, b] of s.firing) regions.push({ from: a, to: b, tone: 'crit', series: i });
      });
      return { series, marks: { lines, regions } };
    }
    let start = 0;
    for (let i = 1; i <= rank.length; i++) {
      if (i === rank.length || rank[i] !== rank[start]) {
        if (rank[start] > 0) regions.push({ from: data.times[start], to: data.times[start] + (i - start) * data.step_ms, tone: TONE[rank[start]] });
        start = i;
      }
    }
    const marks: ChartMarks = { lines, regions };
    return { series, marks };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data, labelOf]);

  if (skip) return <div className="al-preview__empty">{skip}</div>;
  if (!data || !view) return res.error ? <ErrorState message={res.error} onRetry={res.reload} /> : <Loading label="Evaluating the rule over this range" />;

  const fired = data.series.reduce((n, s) => n + s.fired, 0);
  const worst = data.series.some((s) => s.firing.length > 0) ? 'crit' : 'warn';
  const shownGroups = data.series.length;
  return (
    <div className={`al-preview${res.loading ? ' is-refreshing' : ''}`}>
      <div className="al-preview__sum">
        {res.error ? (
          <span className="al-preview__bad"><Icon name="alert" size={13} /> {res.error}</span>
        ) : data.notifications === 0 ? (
          <span><b className="al-preview__none">Would not have fired</b> in this range.</span>
        ) : (
          <span>
            <b className={worst === 'warn' ? 'al-preview__n al-preview__n--warn' : 'al-preview__n'}>Would have notified {data.notifications} {data.notifications === 1 ? 'time' : 'times'}</b>
            {worst === 'warn' ? ' (warning level only)' : ''}
            {data.groups > 1 ? ` across ${data.groups_fired} of ${data.groups} groups` : ''} in this range.
          </span>
        )}
        <span className="al-preview__note">
          Checked every {spell(data.step_ms / 1000)}
          {data.step_ms / 1000 > rule.interval_s ? ' here (the live rule checks more often, so short spikes can be missed in this view)' : ''}
          {data.groups > shownGroups ? ` · showing ${shownGroups} of ${data.groups} groups` : ''}
        </span>
        <LatencyBadge ms={data.ms} stale={res.loading} />
      </div>
      <div className="al-preview__plot">
        <TimeSeriesChart times={data.times} series={view.series} intervalMs={data.step_ms} marks={view.marks} syncKey={null} legend={shownGroups > 1 ? 'always' : 'none'} onZoom={onZoom} onZoomOut={onZoomOut} />
      </div>
      {fired > 0 && shownGroups > 1 && (
        <p className="al-preview__groups">
          The bars along the top show when each group would have been firing (fainter: at the warning level or still pending).{' '}
          {data.series.filter((s) => s.fired > 0).map((s) => `${Object.values(s.group).join(', ') || '(none)'} ${s.fired}×`).join(' · ')}
        </p>
      )}
    </div>
  );
}
