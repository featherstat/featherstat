// Types of the Insights endpoints (docs/API.md §14). The calls themselves are in client.ts.
import type { AlertRuleInput } from './types';

type Ms = number;

export interface InsightSeries {
  dataset: string;
  agg: string;
  field?: string | null;
  filter?: string | null;
  label?: string | null;
}

export type InsightUnit = 'plain' | 'ratio' | 'percent' | 'ms' | 'seconds';

// ---------------------------------------------------------------- explain

export type ExplainCompare = 'previous' | 'week' | 'day' | { from: Ms; to: Ms };

export interface ExplainRequest {
  series: InsightSeries;
  denominator?: InsightSeries | null;
  filter?: string;
  from: Ms;
  to: Ms;
  compare?: ExplainCompare;
  dimensions?: string[];
  limit?: number;
  values?: number;
  depth?: number;
  label?: string;
  unit?: InsightUnit;
}

export interface ExplainTerm {
  dim: string;
  label: string;
  value: string;
}

export interface ExplainFinding {
  rank: number;
  terms: ExplainTerm[];
  filter: string;
  explore_filter: string;
  previous: number | null;
  current: number | null;
  weight_previous: number | null;
  weight_current: number | null;
  contribution: number;
  share: number | null;
  relative_change: number | null;
  score: number;
  sentence: string;
  also: { terms: ExplainTerm[]; filter: string; relation: string; verified: boolean; note: string }[];
}

export interface ExplainDimension {
  dim: string;
  label: string;
  source: 'rollup' | 'rollup+raw' | 'raw';
  truncated: boolean;
  coverage: number | null;
  values: { value: string; filter: string; previous: number | null; current: number | null; contribution: number; share: number | null; score: number }[];
}

export interface ExplainResponse {
  metric: { label: string; noun: string; series: InsightSeries; denominator: InsightSeries | null; filter: string | null; unit: InsightUnit; mode: 'additive' | 'mix' | 'movers' };
  current: { from: Ms; to: Ms; value: number | null };
  previous: { from: Ms; to: Ms; value: number | null };
  compare: string;
  compared_with: string;
  change: { abs: number | null; pct: number | null; direction: 'up' | 'down' | 'flat' };
  headline: string;
  within_noise: boolean;
  summary: string;
  limitation: string | null;
  findings: ExplainFinding[];
  dimensions: ExplainDimension[];
  meta: {
    ms: number;
    statements: number;
    sources: { rollup: number; rollup_and_raw: number; raw: number };
    rollup_backed: boolean;
    looked_inside: string[];
    skipped_raw: boolean;
    skipped_dimensions: string[];
  };
  ms: number;
}

// ----------------------------------------------------------------- impact

export type ImpactActor = 'session' | 'visitor' | 'user';
export type ImpactMeasure = 'bounce' | 'duration' | 'pageviews' | 'events';

export interface ImpactExposure {
  dataset?: 'events' | 'sessions' | 'logs';
  filter?: string;
  label?: string;
  key?: string;
  join?: 'user' | 'session';
  series?: InsightSeries;
  denominator?: InsightSeries;
  op?: 'above' | 'below';
  threshold?: number;
}

export interface ImpactRequest {
  from: Ms;
  to: Ms;
  actor?: ImpactActor;
  exposure: ImpactExposure;
  outcome: { filter?: string; measure?: ImpactMeasure; label?: string };
  filter?: string;
  breakdown?: string;
  order?: 'any' | 'after';
}

export interface ImpactGroup {
  n: number;
  outcome: number;
  value: number | null;
  lo: number | null;
  hi: number | null;
}

export interface ImpactDiff {
  abs: number;
  lo: number;
  hi: number;
  p: number | null;
  enough: boolean;
}

export interface ImpactDimension {
  dim: string;
  label: string;
  imbalance: number;
  adjusted: ImpactDiff | null;
  coverage: number | null;
  /** The adjusted difference in a sentence. */
  summary: string;
  /** What else is worth saying: the gap shrinks, the groups differ here… */
  note: string;
  groups: { value: string; exposed: ImpactGroup; control: ImpactGroup; difference: ImpactDiff | null }[];
}

export interface ImpactResponse {
  actor: ImpactActor;
  noun: string;
  kind: 'events' | 'sessions' | 'logs' | 'time';
  exposure: { label: string; filter: string | null };
  outcome: { label: string; filter: string | null; measure: ImpactMeasure | null; type: 'rate' | 'mean'; unit: InsightUnit };
  exposed: ImpactGroup;
  control: ImpactGroup;
  difference: ImpactDiff | null;
  relative: number | null;
  verdict: 'different' | 'no_clear_difference' | 'not_enough_data' | 'no_exposure';
  sentence: string;
  detail: string;
  caveat: string;
  confounders: ImpactDimension[];
  breakdown: ImpactDimension | null;
  notes: string[];
  time?: { bucket_ms: number; buckets_judged: number; buckets_exposed: number; condition: string };
  ms: number;
}

// ------------------------------------------------------------------- feed

export interface FindingExplain {
  compared_with?: string;
  headline?: string;
  summary?: string;
  limitation?: string | null;
  findings?: { sentence: string; filter: string; explore_filter: string; terms: ExplainTerm[]; previous: number | null; current: number | null; contribution: number; share: number | null }[];
  error?: string;
}

export interface Finding {
  id: string;
  /** Ends in `@<project slug>`. */
  series_key: string;
  /** The project (slug) whose series this is about; null for rows without a project. */
  project?: string | null;
  family: string;
  kind: 'anomaly' | 'stopped' | 'new' | 'forecast';
  status: 'open' | 'resolved' | 'dismissed';
  severity: 'info' | 'warning' | 'critical';
  direction: 'above' | 'below' | '';
  label: string;
  group: string;
  sentence: string;
  value: number | null;
  expected: { low: number; high: number; median: number } | null;
  unit: InsightUnit;
  grain: 'hour' | 'day';
  basis: string;
  bucket: Ms;
  bucket_end: Ms;
  started_at: Ms;
  updated_at: Ms;
  resolved_at: Ms | null;
  dismissed_at: Ms | null;
  buckets: number;
  strength: number;
  series: InsightSeries;
  denominator: InsightSeries | null;
  spark: { step: Ms; times: Ms[]; values: (number | null)[]; low: (number | null)[]; high: (number | null)[] } | null;
  explain: FindingExplain | null;
  forecast: { current: number; per_day: number; days_left: number; limit: number } | null;
}

export interface FeedStatus {
  enabled: boolean;
  last_scan: Ms | null;
  next_scan: Ms;
  last_bucket: Ms | null;
  scan_ms: number;
  queries: number;
  watched: number;
  learning: boolean;
  errors: string[];
}

export interface FindingsResponse {
  findings: Finding[];
  counts: { open: number; resolved: number; dismissed: number; critical: number; warning: number };
  status: FeedStatus;
}

export interface PinnedSeries {
  id?: string;
  label: string;
  series: InsightSeries;
  denominator?: InsightSeries | null;
  bad?: 'up' | 'down' | 'both';
}

export interface InsightSettings {
  enabled: boolean;
  sensitivity: 'low' | 'medium' | 'high';
  min_volume: number;
  weeks: number;
  web: boolean;
  events: boolean;
  services: boolean;
  logs: boolean;
  uptime: boolean;
  hosts: boolean;
  muted: string[];
  pinned: PinnedSeries[];
  disk_days: number;
}

export interface InsightSettingsResponse {
  settings: InsightSettings;
  series?: { key: string; label: string; group: string }[];
  status?: FeedStatus;
}

export interface FindingAlert {
  rule: AlertRuleInput;
  note: string;
  from_finding: string;
}

export interface InsightExamples {
  standard: { pageview: boolean; js_error: boolean; web_vital: boolean; outbound: boolean; engage: boolean };
  events: { name: string; count: number }[];
  services: { service: string; count: number }[];
  log_services: { service: string; count: number }[];
  monitors: { monitor: string; count: number }[];
  users: boolean;
  joins: { requests: null; logs: { key: string; join: 'user' | 'session'; lines: number }[]; note: string };
}
