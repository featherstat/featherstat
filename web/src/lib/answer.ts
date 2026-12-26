// A compact reading of a /api/query answer: what a gallery card shows, and what tests compare.
import type { QueryResult } from '../api/types';
import { groupLabel, tableGroupLabel, tableValueColumns } from './widgets';

export interface AnswerRow {
  /** Output key: a series key or `f0`… */
  key: string;
  label: string;
  value: number | null;
  prev?: number | null;
}

export interface Answer {
  kind: 'scalar' | 'table' | 'timeseries';
  /** scalar: one per value · table: top rows (first value column) · timeseries: one per series, the total. */
  rows: AnswerRow[];
  /** timeseries: the points of each series, for a sparkline. */
  points?: (number | null)[][];
  /** False when the server answered but there is nothing in the window. */
  hasData: boolean;
}

export function answerOf(r: QueryResult | undefined, maxRows = 3): Answer | null {
  if (!r || r.error !== undefined || !r.shape) return null;
  if (r.shape === 'scalar') {
    const rows = r.values.map((v) => ({ key: v.key, label: v.label || v.key, value: v.value, ...(v.prev !== undefined ? { prev: v.prev } : {}) }));
    return { kind: 'scalar', rows, hasData: rows.some((x) => x.value !== null && x.value !== 0) };
  }
  if (r.shape === 'table') {
    const v0 = tableValueColumns(r)[0];
    const rows = r.rows.slice(0, maxRows).map((row) => ({ key: v0 !== undefined ? r.columns[v0].name : '', label: tableGroupLabel(r, row), value: v0 !== undefined && typeof row[v0] === 'number' ? (row[v0] as number) : null }));
    return { kind: 'table', rows, hasData: r.rows.length > 0 };
  }
  const multi = new Set(r.series.map((s) => s.key)).size > 1;
  const shown = r.series.slice(0, maxRows);
  const rows = shown.map((s) => {
    const g = groupLabel(s.group);
    return { key: s.key, label: g ? (multi ? `${s.label || s.key} · ${g}` : g) : s.label || s.key, value: s.total };
  });
  return { kind: 'timeseries', rows, points: shown.map((s) => s.values), hasData: r.series.some((s) => s.values.some((v) => v !== null && v !== 0)) };
}

const round = (v: number | null): number | null => (v === null || !Number.isFinite(v) ? null : Number(v.toPrecision(9)));

/** A stable string of the numbers in an answer (`data-answer` on cards and on Explore). */
export function answerDigest(r: QueryResult | undefined, maxRows = 3): string {
  const a = answerOf(r, maxRows);
  return a ? JSON.stringify({ kind: a.kind, rows: a.rows.map((x) => [x.label, round(x.value)]) }) : '';
}
