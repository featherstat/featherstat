// Turning the flat list of spans of one trace into the rows of a waterfall.
import type { TraceSpan } from '../api/types';

export interface SpanRow {
  span: TraceSpan;
  /** Position in the trace's span list: ids can repeat (a retried export), positions cannot. */
  key: number;
  depth: number;
  children: number;
  /** Milliseconds from the start of the trace. */
  start: number;
  /** Its parent is named but not stored: sampled out, expired, or never sent. */
  orphan: boolean;
}

export const spanStart = (s: TraceSpan) => s.ts + s.us / 1000;

export interface TraceTree {
  t0: number;
  total: number;
  /** Every span, parents before children, siblings by start. */
  rows: SpanRow[];
  services: string[];
  errors: number;
}

export function buildTree(spans: TraceSpan[]): TraceTree {
  const t0 = spans.reduce((m, s) => Math.min(m, spanStart(s)), Infinity);
  const end = spans.reduce((m, s) => Math.max(m, spanStart(s) + s.duration_ms), 0);
  const byId = new Map<string, number>();
  spans.forEach((s, i) => { if (!byId.has(s.span_id)) byId.set(s.span_id, i); });
  const kids = new Map<number, number[]>();
  const tops: number[] = [];
  spans.forEach((s, i) => {
    const p = s.parent_id ? byId.get(s.parent_id) : undefined;
    if (p === undefined || p === i) tops.push(i);
    else kids.set(p, [...(kids.get(p) ?? []), i]);
  });
  const order = (a: number, b: number) => spanStart(spans[a]) - spanStart(spans[b]) || a - b;
  const rows: SpanRow[] = [];
  const seen = new Set<number>();
  const walk = (first: number[]) => {
    // (a stack, not recursion: a trace can be thousands of spans deep)
    const stack = [...first].sort(order).reverse().map((i) => ({ i, depth: 0 }));
    while (stack.length) {
      const { i, depth } = stack.pop()!;
      if (seen.has(i)) continue;
      seen.add(i);
      const s = spans[i];
      const c = [...(kids.get(i) ?? [])].sort(order);
      rows.push({ span: s, key: i, depth, children: c.length, start: spanStart(s) - t0, orphan: depth === 0 && s.parent_id !== '' });
      for (const k of c.reverse()) stack.push({ i: k, depth: depth + 1 });
    }
  };
  walk(tops);
  // spans that name each other as parents hang from nothing: show them all the same
  walk(spans.map((_, i) => i).filter((i) => !seen.has(i)));
  return {
    t0,
    total: Math.max(end - t0, 0.001),
    rows,
    services: [...new Set(rows.map((r) => r.span.service))],
    errors: spans.filter((s) => s.status === 'error').length,
  };
}

/** The rows left when the children of some are folded away. */
export function visibleRows(rows: SpanRow[], folded: ReadonlySet<number>): SpanRow[] {
  const out: SpanRow[] = [];
  let hide = Infinity;
  for (const r of rows) {
    if (r.depth > hide) continue;
    hide = folded.has(r.key) ? r.depth : Infinity;
    out.push(r);
  }
  return out;
}

/** `340 µs`, `12.3 ms`, `2.41 s`, `3m 05s`. */
export function formatMs(ms: number): string {
  if (ms < 1) return `${Math.round(ms * 1000)} µs`;
  if (ms < 100) return `${ms.toFixed(1)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(2)} s`;
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
}
