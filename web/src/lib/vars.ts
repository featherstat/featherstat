// Template variables (API.md §6): `$name` in a filter is replaced client-side
// by the variable's value before the request is sent. `*` means "no
// restriction", so the whole `field:$name` term is dropped.
import type { FunnelSpec, Query, StreamSpec } from '../api/types';

export type VarValues = Record<string, string>;

const needsQuotes = (v: string) => /[\s()":]/.test(v) || v === '';

export function quoteValue(v: string): string {
  return needsQuotes(v) ? `"${v.replace(/"/g, '\\"')}"` : v;
}

/** Remove operators and parentheses left dangling after a term was dropped. */
function tidy(filter: string): string {
  let s = filter;
  let prev: string;
  do {
    prev = s;
    s = s
      .replace(/\(\s*\)/g, ' ')
      .replace(/\(\s*(?:AND|OR)\b/g, '(')
      .replace(/\b(?:AND|OR)\s*\)/g, ')')
      .replace(/\b(AND|OR)\s+(?:AND|OR)\b/g, '$1')
      .replace(/\b(?:NOT)\s+(?=(?:AND|OR)\b|\)|$)/g, ' ')
      .replace(/^\s*(?:AND|OR)\b/, '')
      .replace(/\b(?:AND|OR)\s*$/, '')
      .replace(/\s+/g, ' ')
      .trim();
  } while (s !== prev);
  return s;
}

export function applyVars(filter: string | undefined, vars: VarValues): string {
  if (!filter || !filter.includes('$')) return filter ?? '';
  let dropped = false;
  const out = filter.replace(
    /(-?[A-Za-z_][\w.]*:(?:>=|<=|>|<)?)?\$([A-Za-z_]\w*)/g,
    (whole, prefix: string | undefined, name: string) => {
      if (!(name in vars)) return whole;
      const v = vars[name];
      if (v === '*' || v === '') {
        dropped = true;
        return '';
      }
      return (prefix ?? '') + quoteValue(v);
    },
  );
  return dropped ? tidy(out) : out;
}

export function applyVarsToQuery(q: Query, vars: VarValues): Query {
  if (!Object.keys(vars).length) return q;
  const filter = applyVars(q.filter, vars);
  return {
    ...q,
    filter: filter || undefined,
    series: q.series.map((s) => (s.filter ? { ...s, filter: applyVars(s.filter, vars) || undefined } : s)),
  };
}

export function applyVarsToFunnel(f: FunnelSpec, vars: VarValues): FunnelSpec {
  return {
    ...f,
    filter: applyVars(f.filter, vars),
    steps: f.steps.map((s) => ({ ...s, filter: applyVars(s.filter, vars) })),
  };
}

export function applyVarsToStream(s: StreamSpec, vars: VarValues): StreamSpec {
  return { ...s, filter: applyVars(s.filter, vars) };
}
