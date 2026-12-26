// The filter language (docs/API.md §2) as a list of plain clauses, and back.
// Only what the sentence builder can show is parsed: terms ANDed together. Anything with a
// top-level OR, NOT or nested grouping returns null and stays text.
import { quoteValue } from './vars';

export type FilterOp =
  | 'is' | 'is_not' | 'contains' | 'not_contains' | 'starts' | 'ends' | 'matches' | 'not_matches'
  | 'gt' | 'gte' | 'lt' | 'lte' | 'set' | 'not_set' | 'text';

export interface Clause {
  /** Field name; empty for `text` (a bare word matched against the dataset's text field). */
  field: string;
  op: FilterOp;
  values: string[];
}

export const OP_WORDS: Record<FilterOp, string> = {
  is: 'is',
  is_not: 'is not',
  contains: 'contains',
  not_contains: 'does not contain',
  starts: 'starts with',
  ends: 'ends with',
  matches: 'matches',
  not_matches: 'does not match',
  gt: 'is more than',
  gte: 'is at least',
  lt: 'is less than',
  lte: 'is at most',
  set: 'is set',
  not_set: 'is not set',
  text: 'contains',
};

export const NUMBER_OPS: FilterOp[] = ['is', 'is_not', 'gt', 'gte', 'lt', 'lte', 'set', 'not_set'];
export const STRING_OPS: FilterOp[] = ['is', 'is_not', 'contains', 'not_contains', 'starts', 'ends', 'set', 'not_set'];
export const opTakesValue = (op: FilterOp): boolean => op !== 'set' && op !== 'not_set';
export const opIsMulti = (op: FilterOp): boolean => op === 'is' || op === 'is_not';

/** Split on spaces that are outside quotes and parentheses. */
function splitTerms(text: string): string[] | null {
  const out: string[] = [];
  let cur = '';
  let depth = 0;
  let quote = false;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) {
      cur += ch;
      if (ch === '\\' && i + 1 < text.length) cur += text[++i];
      else if (ch === '"') quote = false;
      continue;
    }
    if (ch === '"') {
      quote = true;
      cur += ch;
    } else if (ch === '(') {
      depth++;
      cur += ch;
    } else if (ch === ')') {
      depth--;
      if (depth < 0) return null;
      cur += ch;
    } else if (/\s/.test(ch) && depth === 0) {
      if (cur) out.push(cur);
      cur = '';
    } else cur += ch;
  }
  if (quote || depth !== 0) return null;
  if (cur) out.push(cur);
  return out;
}

const unquote = (s: string): string | null => {
  if (!s.startsWith('"')) return s.includes('"') ? null : s;
  if (s.length < 2 || !s.endsWith('"')) return null;
  return s.slice(1, -1).replace(/\\(.)/g, '$1');
};

function parseValue(field: string, raw: string, neg: boolean): Clause | null {
  if (raw === '') return null;
  if (raw === '*') return { field, op: neg ? 'not_set' : 'set', values: [] };
  if (raw.startsWith('(')) {
    if (!raw.endsWith(')')) return null;
    const parts = splitTerms(raw.slice(1, -1));
    if (!parts || !parts.length) return null;
    const values: string[] = [];
    let expectValue = true;
    for (const p of parts) {
      if (expectValue) {
        if (p === 'OR' || p === 'AND' || p === 'NOT' || p.startsWith('(') || p.startsWith('-')) return null;
        const v = unquote(p);
        if (v === null || (!p.startsWith('"') && (p.includes('*') || /^[<>]/.test(p)))) return null;
        values.push(v);
      } else if (p !== 'OR') return null;
      expectValue = !expectValue;
    }
    if (expectValue) return null;
    return { field, op: neg ? 'is_not' : 'is', values };
  }
  const cmp = /^(>=|<=|>|<)(.+)$/.exec(raw);
  if (cmp) {
    if (neg) return null;
    const v = unquote(cmp[2]);
    if (v === null) return null;
    return { field, op: cmp[1] === '>' ? 'gt' : cmp[1] === '>=' ? 'gte' : cmp[1] === '<' ? 'lt' : 'lte', values: [v] };
  }
  if (raw.startsWith('"')) {
    const v = unquote(raw);
    return v === null ? null : { field, op: neg ? 'is_not' : 'is', values: [v] };
  }
  if (raw.includes('"') || raw.includes('(') || raw.includes(')')) return null;
  if (raw.includes('*')) {
    const inner = raw.replace(/^\*/, '').replace(/\*$/, '');
    const lead = raw.startsWith('*');
    const trail = raw.endsWith('*');
    if (!inner.includes('*') && inner) {
      if (lead && trail) return { field, op: neg ? 'not_contains' : 'contains', values: [inner] };
      if (!neg && trail) return { field, op: 'starts', values: [inner] };
      if (!neg && lead) return { field, op: 'ends', values: [inner] };
    }
    return { field, op: neg ? 'not_matches' : 'matches', values: [raw] };
  }
  return { field, op: neg ? 'is_not' : 'is', values: [raw] };
}

/** Clauses of a filter, or null when it uses something the picker cannot show. */
export function parseFilter(text: string | undefined | null): Clause[] | null {
  const src = (text ?? '').trim();
  if (!src) return [];
  const terms = splitTerms(src);
  if (!terms) return null;
  const out: Clause[] = [];
  for (const t of terms) {
    if (t === 'AND') continue;
    if (t === 'OR' || t === 'NOT' || t.startsWith('(')) return null;
    const m = /^(-?)([A-Za-z_][\w.]*):(.*)$/.exec(t);
    if (m) {
      const c = parseValue(m[2], m[3], m[1] === '-');
      if (!c) return null;
      out.push(c);
      continue;
    }
    if (t.startsWith('-')) return null;
    const v = unquote(t);
    if (v === null || v === '' || (!t.startsWith('"') && t.includes('*'))) return null;
    out.push({ field: '', op: 'text', values: [v] });
  }
  return out;
}

const WORDS = new Set(['AND', 'OR', 'NOT']);
const quote = (v: string): string => (WORDS.has(v) || /^[<>-]/.test(v) || v.includes('*') ? `"${v.replace(/"/g, '\\"')}"` : quoteValue(v));
/** Wildcards do not work inside quotes, so anything that would need them becomes a wildcard itself. */
const wild = (v: string): string => v.trim().replace(/[\s"():*]+/g, '*');

export function formatClause(c: Clause): string {
  const v0 = c.values[0] ?? '';
  switch (c.op) {
    case 'is':
    case 'is_not': {
      const neg = c.op === 'is_not' ? '-' : '';
      if (!c.values.length) return '';
      return c.values.length === 1 ? `${neg}${c.field}:${quote(v0)}` : `${neg}${c.field}:(${c.values.map(quote).join(' OR ')})`;
    }
    case 'contains':
      return v0 ? `${c.field}:*${wild(v0)}*` : '';
    case 'not_contains':
      return v0 ? `-${c.field}:*${wild(v0)}*` : '';
    case 'starts':
      return v0 ? `${c.field}:${wild(v0)}*` : '';
    case 'ends':
      return v0 ? `${c.field}:*${wild(v0)}` : '';
    case 'matches':
      return v0 ? `${c.field}:${v0.replace(/[\s"()]+/g, '*')}` : '';
    case 'not_matches':
      return v0 ? `-${c.field}:${v0.replace(/[\s"()]+/g, '*')}` : '';
    case 'gt':
      return v0 ? `${c.field}:>${v0.trim()}` : '';
    case 'gte':
      return v0 ? `${c.field}:>=${v0.trim()}` : '';
    case 'lt':
      return v0 ? `${c.field}:<${v0.trim()}` : '';
    case 'lte':
      return v0 ? `${c.field}:<=${v0.trim()}` : '';
    case 'set':
      return `${c.field}:*`;
    case 'not_set':
      return `-${c.field}:*`;
    case 'text':
      return v0 ? (/[\s()":*-]/.test(v0) || WORDS.has(v0) ? `"${v0.replace(/"/g, '\\"')}"` : v0) : '';
  }
}

export const formatFilter = (clauses: Clause[]): string => clauses.map(formatClause).filter(Boolean).join(' ');

/** Stable identity of a clause, for comparing filters regardless of how they were typed. */
export const clauseKey = (c: Clause): string => `${c.field}|${c.op}|${[...c.values].sort().join('\u0001')}`;

/** AND two filter texts; the second is wrapped when it holds a top-level OR. */
export function andFilters(a: string, b: string): string {
  const x = a.trim();
  const y = b.trim();
  if (!x) return y;
  if (!y) return x;
  return `${x} ${parseFilter(y) ? y : `(${y})`}`;
}
