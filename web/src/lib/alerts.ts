// Words, defaults and starter templates for alert rules (API.md §11). Shared by the
// Alerts pages, the rule form and the Uptime page.
import type {
  AlertCondition, AlertGroupState, AlertOp, AlertRule, AlertRuleInput, AlertState, ChannelType, Query,
} from '../api/types';
import { formatNumber } from './format';

export const OPS: { value: AlertOp; label: string; sign: string }[] = [
  { value: 'above', label: 'is above', sign: '>' },
  { value: 'above_or_equal', label: 'is at or above', sign: '≥' },
  { value: 'below', label: 'is below', sign: '<' },
  { value: 'below_or_equal', label: 'is at or below', sign: '≤' },
  { value: 'equals', label: 'equals', sign: '=' },
  { value: 'not_equals', label: 'does not equal', sign: '≠' },
];

export const opSign = (op: AlertOp): string => OPS.find((o) => o.value === op)?.sign ?? '?';
export const opLabel = (op: AlertOp): string => OPS.find((o) => o.value === op)?.label ?? op;
/** A warning line only makes sense with a direction. */
export const opHasWarning = (op: AlertOp): boolean => op.startsWith('above') || op.startsWith('below');

export const WINDOWS = [60, 120, 300, 600, 900, 1800, 3600, 7200, 21600, 86400];
export const INTERVALS = [10, 30, 60, 120, 300, 600, 1800, 3600];
export const FORS = [0, 60, 120, 300, 600, 900, 1800, 3600];
export const RENOTIFY = [0, 15, 30, 60, 180, 360, 720, 1440];

/** 300 → "5 minutes" */
export function spell(seconds: number): string {
  const unit = (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`;
  if (seconds < 60) return unit(seconds, 'second');
  if (seconds < 3600) return seconds % 60 === 0 ? unit(seconds / 60, 'minute') : `${Math.floor(seconds / 60)} min ${seconds % 60} s`;
  if (seconds < 86400) return seconds % 3600 === 0 ? unit(seconds / 3600, 'hour') : `${(seconds / 3600).toFixed(1)} hours`;
  return seconds % 86400 === 0 ? unit(seconds / 86400, 'day') : `${(seconds / 86400).toFixed(1)} days`;
}

/** Offer the standard choices plus whatever the rule already has. */
export const withCurrent = (options: number[], current: number): number[] =>
  [...new Set([...options, current])].filter((n) => Number.isFinite(n)).sort((a, b) => a - b);

export function fmtValue(v: number | null | undefined): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return '–';
  const a = Math.abs(v);
  return formatNumber(v, Number.isInteger(v) ? 0 : a >= 100 ? 1 : a >= 1 ? 2 : 4);
}

export const conditionText = (c: AlertCondition): string => `${opSign(c.op)} ${fmtValue(c.threshold)}`;

export function groupText(group: Record<string, string> | undefined | null): string {
  const e = Object.entries(group ?? {});
  if (!e.length) return '';
  return e.map(([k, v]) => `${k}: ${v === '' ? '(none)' : v}`).join(', ');
}

/** What the list shows for a rule: the engine state, with "muted" laid over it. */
export type ShownState = AlertState | 'muted';

export const STATE_WORD: Record<ShownState, string> = {
  firing: 'Firing',
  pending: 'Pending',
  ok: 'OK',
  no_data: 'No data',
  unknown: 'Starting',
  paused: 'Paused',
  muted: 'Muted',
};

export const STATE_HINT: Record<ShownState, string> = {
  firing: 'The condition is met and notifications have gone out.',
  pending: 'The condition is met, but not yet for as long as the rule asks.',
  ok: 'The condition is not met.',
  no_data: 'The query returned nothing for the last window.',
  unknown: 'Waiting for the first evaluation.',
  paused: 'This rule is switched off and is not evaluated.',
  muted: 'Evaluated as usual, but notifications are held back.',
};

/** Firing shows through a mute (you still want to see it); everything else reads "muted". */
export function shownState(r: AlertRule): ShownState {
  if (r.status.state === 'paused') return 'paused';
  if (r.status.muted && r.status.state !== 'firing') return 'muted';
  return r.status.state;
}

const ORDER: Record<ShownState, number> = { firing: 0, pending: 1, no_data: 2, unknown: 3, ok: 4, muted: 5, paused: 6 };

/** Firing first, then pending; within a state, the most recently changed first. */
export function sortRules(rules: AlertRule[]): AlertRule[] {
  return [...rules].sort((a, b) => ORDER[shownState(a)] - ORDER[shownState(b)] || (b.status.since ?? 0) - (a.status.since ?? 0) || a.name.localeCompare(b.name));
}

export const stateTone = (s: ShownState | AlertGroupState['state'], level?: string | null): 'crit' | 'warn' | 'good' | 'dim' =>
  s === 'firing' ? (level === 'warning' || level === 'info' ? 'warn' : 'crit') : s === 'pending' ? 'warn' : s === 'ok' ? 'good' : 'dim';

export const CHANNEL_WORD: Record<ChannelType, string> = { webhook: 'Webhook', slack: 'Slack', email: 'Email' };
export const CHANNEL_ICON: Record<ChannelType, string> = { webhook: 'link', slack: 'chat', email: 'mail' };

export const BLANK_RULE: AlertRuleInput = {
  name: '',
  query: { series: [{ key: 'a', dataset: 'requests', agg: 'count' }] },
  condition: { op: 'above', threshold: 0, warning: null },
  window_s: 300,
  interval_s: 60,
  for_s: 0,
  no_data: 'ok',
  severity: 'critical',
  channels: [],
  enabled: true,
  renotify_min: 0,
  message: '',
};

export const ruleInput = (r: AlertRule): AlertRuleInput => ({
  name: r.name,
  query: r.query,
  condition: r.condition,
  window_s: r.window_s,
  interval_s: r.interval_s,
  for_s: r.for_s,
  no_data: r.no_data,
  severity: r.severity,
  channels: r.channels,
  enabled: r.enabled,
  renotify_min: r.renotify_min,
  message: r.message,
  project: r.project ?? null,
  source: r.source ?? null,
});

/** A rule's query as the builder edits it (the builder works on full §3 queries). */
export const toBuilderQuery = (q: AlertRuleInput['query']): Query => ({ id: 'alert', shape: 'scalar', ...q });
export const fromBuilderQuery = (q: Query): AlertRuleInput['query'] => {
  const out: AlertRuleInput['query'] = { series: q.series };
  if (q.formulas?.length) out.formulas = q.formulas.slice(0, 1);
  if (q.filter?.trim()) out.filter = q.filter.trim();
  if (q.group_by?.length) out.group_by = q.group_by;
  return out;
};

/** One sentence that says what the rule does, for the list and the form. */
export function describeRule(r: Pick<AlertRuleInput, 'condition' | 'window_s' | 'for_s' | 'query'>): string {
  const by = r.query.group_by?.length ? `, for each ${r.query.group_by.join(' and ')}` : '';
  const hold = r.for_s > 0 ? ` for ${spell(r.for_s)}` : '';
  return `Value over the last ${spell(r.window_s)} ${opLabel(r.condition.op)} ${fmtValue(r.condition.threshold)}${hold}${by}`;
}

export interface AlertTemplate {
  id: string;
  title: string;
  blurb: string;
  icon: string;
  rule: AlertRuleInput;
}

/**
 * Starting points built on the datasets and names every install has: `checks` (uptime
 * probes), `requests`, `events`, and the `system.*` metrics the host agent reports.
 */
export const TEMPLATES: AlertTemplate[] = [
  {
    id: 'monitor-down',
    title: 'A monitor is down',
    blurb: 'Any uptime monitor failing more than half of its checks over three minutes.',
    icon: 'uptime',
    rule: {
      ...BLANK_RULE,
      name: 'A monitor is down',
      query: { series: [{ key: 'a', dataset: 'checks', agg: 'avg', field: 'ok', label: 'Share of checks passed' }], group_by: ['monitor'] },
      condition: { op: 'below', threshold: 0.5, warning: null },
      window_s: 180,
      interval_s: 30,
      message: '{{group.monitor}} passed only {{value}} of its checks in the last {{window}}.',
    },
  },
  {
    id: 'error-rate',
    title: 'Error rate above 5%',
    blurb: 'Share of requests answered with a 5xx status, per service.',
    icon: 'alert',
    rule: {
      ...BLANK_RULE,
      name: 'Error rate above 5%',
      query: {
        series: [
          { key: 'a', dataset: 'requests', agg: 'count', label: 'Requests' },
          { key: 'b', dataset: 'requests', agg: 'count', filter: 'status_class:5xx', label: 'Errors' },
        ],
        formulas: [{ expr: 'b / a * 100', label: 'Error rate (%)' }],
        group_by: ['service'],
      },
      condition: { op: 'above', threshold: 5, warning: 2 },
      for_s: 120,
      message: '{{group.service}} is failing {{value}}% of its requests (limit {{threshold}}%).',
    },
  },
  {
    id: 'latency',
    title: 'p95 latency above 500 ms',
    blurb: 'The slowest 5% of HTTP requests take longer than half a second, per service.',
    icon: 'perf',
    rule: {
      ...BLANK_RULE,
      name: 'p95 latency above 500 ms',
      query: { series: [{ key: 'a', dataset: 'requests', agg: 'p95', field: 'duration_ms', filter: 'kind:http', label: 'p95 latency (ms)' }], group_by: ['service'] },
      condition: { op: 'above', threshold: 500, warning: null },
      for_s: 300,
      severity: 'warning',
      message: '{{group.service}}: p95 latency is {{value}} ms over the last {{window}}.',
    },
  },
  {
    id: 'no-events',
    title: 'No events received for 10 minutes',
    blurb: 'Tracking has gone quiet: the website is down, or the tracker is not loading.',
    icon: 'events',
    rule: {
      ...BLANK_RULE,
      name: 'No events received for 10 minutes',
      query: { series: [{ key: 'a', dataset: 'events', agg: 'count', label: 'Events' }] },
      condition: { op: 'below', threshold: 1, warning: null },
      window_s: 600,
      no_data: 'alert',
      message: 'No events have arrived in the last {{window}}.',
    },
  },
  {
    id: 'disk',
    title: 'Disk above 90%',
    blurb: 'A host reported by the agent is running out of disk space.',
    icon: 'table',
    rule: {
      ...BLANK_RULE,
      name: 'Disk above 90%',
      query: { series: [{ key: 'a', dataset: 'metrics', agg: 'avg', field: 'value', filter: 'name:system.disk.used_pct', label: 'Disk used (%)' }], group_by: ['host'] },
      condition: { op: 'above', threshold: 90, warning: 80 },
      for_s: 300,
      renotify_min: 360,
      message: 'Disk on {{group.host}} is {{value}}% full.',
    },
  },
];
