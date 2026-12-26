// Links into the Insights page: the Explain tool keeps its question in `?x=`.
import type { InsightSeries } from '../api/insights';
import type { Query, QuerySeries, Widget } from '../api/types';
import { currentWindow, useTime } from '../store/time';
import { applyVarsToQuery, type VarValues } from './vars';
import { isQuery } from './widgets';

export type ExplainPreset = '1h' | '24h' | '7d' | '30d';
export const EXPLAIN_PRESET_MS: Record<ExplainPreset, number> = { '1h': 3_600_000, '24h': 86_400_000, '7d': 7 * 86_400_000, '30d': 30 * 86_400_000 };

export interface ExplainState {
  /** One series is explained; with two, the first divided by the second. */
  query: Query;
  win: ExplainPreset | { from: number; to: number };
  compare: 'previous' | 'week' | 'day';
  label?: string;
  /** Also look where it means reading raw rows. */
  deep?: boolean;
}

export function explainQuery(series: InsightSeries, denominator?: InsightSeries | null, filter?: string): Query {
  const s = (key: string, x: InsightSeries): QuerySeries => ({ key, dataset: x.dataset, agg: x.agg, ...(x.field ? { field: x.field } : {}), ...(x.filter ? { filter: x.filter } : {}) });
  return { id: 'x', shape: 'scalar', series: denominator ? [s('a', series), s('b', denominator)] : [s('a', series)], ...(filter ? { filter } : {}) };
}

export function explainLink(s: ExplainState): string {
  return `/insights?tab=explain&x=${encodeURIComponent(JSON.stringify(s))}`;
}

/** "Why did this move?" for a dashboard widget: its first series over the dashboard's time range. */
export function explainHrefForWidget(w: Widget, vars: VarValues): string | null {
  if (!isQuery(w.query) || !w.query.series.length) return null;
  const q = applyVarsToQuery(w.query, vars);
  const first = q.series[0];
  const range = useTime.getState().range;
  const win = range && range in EXPLAIN_PRESET_MS ? (range as ExplainPreset) : currentWindow();
  return explainLink({ query: { id: 'x', shape: 'scalar', series: [{ ...first, key: 'a' }], ...(q.filter ? { filter: q.filter } : {}) }, win, compare: 'previous', label: first.label || (q.series.length === 1 && !q.formulas?.length ? w.title : undefined) });
}
