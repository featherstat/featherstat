// What to offer at the caret of the SQL editor. It reads the statement up to the caret to
// know which clause it is in and whether a value or a continuation is expected, so it can
// offer what comes next: tables after FROM, operators after a column, AND / GROUP BY after
// a finished condition, and so on. Inside a quoted string it asks for a column's real values.
import type { Schema, SchemaDataset } from '../api/types';

export type SuggestionKind = 'table' | 'column' | 'keyword' | 'function' | 'snippet' | 'value';

export interface Suggestion {
  label: string;
  /** Text that replaces the typed word. `|` marks where the caret lands (removed on insert). */
  insert: string;
  kind: SuggestionKind;
  detail?: string;
}

export interface ValueLookup {
  dataset: string;
  field: string;
  q: string;
}

export interface Completion {
  /** Replace text[from, to) with the chosen suggestion. */
  from: number;
  to: number;
  items: Suggestion[];
  /** Nothing was typed and nobody asked: show the list, but Enter and Tab keep their meaning. */
  passive: boolean;
  /** Set when the caret is inside a string compared with a known column: fetch its values. */
  values?: ValueLookup;
}

interface Column {
  name: string;
  type: string;
}

export interface CatalogTable {
  name: string;
  detail: string;
  columns: Column[];
  /** One of the main tables (events, sessions, …) rather than an internal one. */
  core: boolean;
  dataset?: SchemaDataset;
}

export type Catalog = CatalogTable[];

/** SQL that lists every table and column; its rows feed `buildCatalog`. */
export const CATALOG_SQL = "select name, unnest(column_names), lower(unnest(column_types)) from (show all tables) where schema = 'main'";

const INTERNAL: [RegExp, string][] = [
  [/^r_.*_(1m|15m|1h|1d)$/, 'rollup'],
  [/^d_/, 'rollup, open day'],
  [/^l_/, 'first and last seen'],
  [/^qd?_/, 'percentile sketch'],
  [/^event_props$/, 'event properties'],
];

/** The main tables from the schema, plus every other table the database has. */
export function buildCatalog(schema: Schema, rows: unknown[][] = []): Catalog {
  const out: Catalog = schema.datasets.map((d) => ({
    name: d.name,
    detail: d.label,
    core: true,
    dataset: d,
    columns: [{ name: 'ts', type: 'bigint ms' }, ...d.fields.map((f) => ({ name: f.name, type: f.type })), ...(d.json_field ? [{ name: d.json_field, type: 'json' }] : [])],
  }));
  const known = new Map(out.map((t) => [t.name, t]));
  for (const r of rows) {
    const [table, column, type] = [String(r[0]), String(r[1]), String(r[2])];
    // account, key and audit tables cannot be read with SQL: do not offer them
    if (table.startsWith('meta_')) continue;
    let t = known.get(table);
    if (!t) {
      t = { name: table, detail: INTERNAL.find(([re]) => re.test(table))?.[1] ?? 'table', columns: [], core: false };
      known.set(table, t);
      out.push(t);
    }
    if (!t.core && !t.columns.some((c) => c.name === column)) t.columns.push({ name: column, type });
    // a main table can have columns the schema does not describe
    else if (t.core && !t.columns.some((c) => c.name === column)) t.columns.push({ name: column, type });
  }
  return out;
}

const FUNCTIONS: [string, string][] = [
  ['count', 'rows, or count(distinct x)'],
  ['sum', 'total'],
  ['avg', 'mean'],
  ['min', 'smallest'],
  ['max', 'largest'],
  ['median', 'middle value'],
  ['quantile_cont', 'quantile_cont(x, 0.95)'],
  ['approx_count_distinct', 'fast distinct count'],
  ['arg_max', 'arg_max(x, by)'],
  ['arg_min', 'arg_min(x, by)'],
  ['string_agg', "string_agg(x, ', ')"],
  ['list', 'collect into a list'],
  ['epoch_ms', 'ms → timestamp'],
  ['date_trunc', "date_trunc('hour', t)"],
  ['time_bucket', "time_bucket(interval '15 minutes', t)"],
  ['strftime', "strftime(t, '%Y-%m-%d')"],
  ['coalesce', 'first non-null'],
  ['nullif', 'null when equal'],
  ['round', 'round(x, digits)'],
  ['lower', 'lower case'],
  ['upper', 'upper case'],
  ['length', 'characters'],
  ['contains', 'contains(text, part)'],
  ['starts_with', 'starts_with(text, prefix)'],
  ['regexp_matches', 'regexp_matches(text, pattern)'],
  ['regexp_extract', 'regexp_extract(text, pattern, group)'],
  ['json_extract_string', "json_extract_string(props, '$.key')"],
  ['cast', 'cast(x as type)'],
  ['try_cast', 'null when it cannot convert'],
  ['row_number', 'row_number() over (…)'],
  ['lag', 'previous row: lag(x) over (…)'],
];

const GENERIC_KEYWORDS = [
  'select', 'from', 'where', 'group by', 'order by', 'having', 'limit', 'offset', 'distinct', 'as', 'and', 'or', 'not', 'in',
  'is null', 'is not null', 'like', 'ilike', 'between', 'case', 'when', 'then', 'else', 'end', 'join', 'left join', 'inner join',
  'cross join', 'on', 'using', 'union all', 'with', 'desc', 'asc', 'over', 'partition by', 'filter', 'qualify', 'true', 'false',
  'null', 'interval', 'exists',
];

const kw = (label: string, detail?: string, insert?: string): Suggestion => ({ label, insert: insert ?? `${label} `, kind: 'keyword', detail });
const TS_RANGE: Suggestion = { label: 'ts in range', insert: 'ts >= $from and ts < $to ', kind: 'snippet', detail: 'the selected time range' };
const BINDS: Suggestion[] = [
  { label: '$from', insert: '$from', kind: 'snippet', detail: 'range start, ms' },
  { label: '$to', insert: '$to', kind: 'snippet', detail: 'range end, ms' },
  // the project / source chosen in the top bar: their slugs as strings, NULL when all are shown
  { label: '$project', insert: '$project', kind: 'snippet', detail: 'chosen project (slug) or NULL' },
  { label: '$source', insert: '$source', kind: 'snippet', detail: 'chosen source (slug) or NULL' },
];
const OPERATORS: Suggestion[] = [
  kw('=', 'equals'), kw('!=', 'differs'), kw('>'), kw('>='), kw('<'), kw('<='),
  kw('in', 'one of a list', 'in (|)'), kw('not in', 'none of a list', 'not in (|)'),
  kw('like', '% matches anything', "like '|'"), kw('ilike', 'like, ignoring case', "ilike '|'"),
  kw('is null'), kw('is not null'), kw('between', 'between a and b'),
];

const NOT_AN_ALIAS = new Set(['where', 'group', 'order', 'having', 'limit', 'join', 'left', 'right', 'inner', 'outer', 'full', 'cross', 'on', 'using', 'union', 'as', 'qualify', 'window', 'offset', 'select']);

/** Tables the statement names, by the name or alias it uses, plus the names of its WITH blocks. */
export function referenced(text: string, catalog: Catalog): Map<string, CatalogTable> {
  const out = new Map<string, CatalogTable>();
  const byName = new Map(catalog.map((t) => [t.name.toLowerCase(), t]));
  for (const m of text.matchAll(/(?:\bwith|,)\s+([a-z_]\w*)\s+as\s*\(/gi)) {
    const name = m[1].toLowerCase();
    if (!byName.has(name)) byName.set(name, { name: m[1], detail: 'defined in this query', columns: [], core: false });
  }
  for (const m of text.matchAll(/\b(?:from|join)\s+([a-z_]\w*)(?:\s+(?:as\s+)?([a-z_]\w*))?/gi)) {
    const t = byName.get(m[1].toLowerCase());
    if (!t) continue;
    out.set(t.name.toLowerCase(), t);
    if (m[2] && !NOT_AN_ALIAS.has(m[2].toLowerCase())) out.set(m[2].toLowerCase(), t);
  }
  return out;
}

function withBlocks(text: string, catalog: Catalog): Suggestion[] {
  const have = new Set(catalog.map((t) => t.name.toLowerCase()));
  const out: Suggestion[] = [];
  for (const m of text.matchAll(/(?:\bwith|,)\s+([a-z_]\w*)\s+as\s*\(/gi)) {
    if (!have.has(m[1].toLowerCase())) out.push({ label: m[1], insert: `${m[1]} `, kind: 'table', detail: 'defined in this query' });
  }
  return out;
}

type Clause = 'start' | 'with' | 'select' | 'from' | 'on' | 'where' | 'group' | 'having' | 'order' | 'limit' | 'expr';
interface Token {
  v: string;
  /** word, number, string, or punctuation */
  t: 'w' | 'n' | 's' | 'p';
}
interface Level {
  clause: Clause;
  /** Tokens since the clause, or the last AND / OR / comma, began. */
  part: Token[];
  joining: boolean;
}

/** Where the caret is: 'code', inside a '…' string, or inside a -- comment. Also the tokens before it. */
function scan(before: string): { region: 'code' | 'string' | 'comment'; tokens: Token[] } {
  const tokens: Token[] = [];
  const re = /--[^\n]*(\n|$)|'(?:[^']|'')*('|$)|[A-Za-z_$][\w$]*|\d+(?:\.\d+)?|<>|!=|<=|>=|\|\||[^\s]/g;
  for (let m = re.exec(before); m; m = re.exec(before)) {
    const v = m[0];
    if (v.startsWith('--')) {
      if (!m[1]) return { region: 'comment', tokens };
    } else if (v[0] === "'") {
      if (!m[2]) return { region: 'string', tokens };
      tokens.push({ v, t: 's' });
    } else if (/^[A-Za-z_$]/.test(v)) tokens.push({ v: v.toLowerCase(), t: 'w' });
    else if (/^\d/.test(v)) tokens.push({ v, t: 'n' });
    else tokens.push({ v, t: 'p' });
  }
  return { region: 'code', tokens };
}

const CLAUSE_WORD: Record<string, Clause> = { select: 'select', from: 'from', where: 'where', having: 'having', limit: 'limit', offset: 'limit', on: 'on', using: 'on', with: 'with', qualify: 'having' };
const COMPARES = new Set(['=', '!=', '<>', '<', '>', '<=', '>=', 'like', 'ilike', 'in', 'between', 'is']);
// after one of these a value is expected, not a continuation
const WANTS_VALUE = new Set(['select', 'distinct', 'where', 'and', 'or', 'not', 'on', 'by', 'having', 'when', 'then', 'else', 'case', 'like', 'ilike', 'between', 'limit', 'offset', 'qualify', 'all', 'using']);

function levels(tokens: Token[]): Level[] {
  const stack: Level[] = [{ clause: 'start', part: [], joining: false }];
  for (let i = 0; i < tokens.length; i++) {
    const k = tokens[i];
    let top = stack[stack.length - 1];
    if (k.t === 'p' && k.v === '(') {
      top.part.push(k);
      stack.push({ clause: 'expr', part: [], joining: false });
      continue;
    }
    if (k.t === 'p' && k.v === ')') {
      if (stack.length > 1) stack.pop();
      top = stack[stack.length - 1];
      top.part.push({ v: ')', t: 'p' });
      continue;
    }
    if (k.t === 'p' && k.v === ';') {
      stack.length = 1;
      stack[0] = { clause: 'start', part: [], joining: false };
      continue;
    }
    if (k.t === 'w') {
      const c = CLAUSE_WORD[k.v];
      if (c) {
        top.clause = c;
        top.part = [];
        if (c === 'on') top.joining = false;
        if (c !== 'from' && c !== 'on') top.joining = false;
        continue;
      }
      if (k.v === 'by' && i > 0 && (tokens[i - 1].v === 'group' || tokens[i - 1].v === 'order') && top.clause !== 'expr') {
        top.clause = tokens[i - 1].v === 'group' ? 'group' : 'order';
        top.part = [];
        continue;
      }
      if (k.v === 'join') {
        top.clause = 'from';
        top.part = [];
        top.joining = true;
        continue;
      }
      if (k.v === 'union' || k.v === 'intersect' || k.v === 'except') {
        top.clause = 'start';
        top.part = [];
        continue;
      }
      if ((k.v === 'and' || k.v === 'or') && (top.clause === 'where' || top.clause === 'on' || top.clause === 'having')) {
        // BETWEEN a AND b is one condition
        if (!(k.v === 'and' && top.part.some((p) => p.v === 'between') && !top.part.some((p) => p.v === '\u0000and'))) {
          top.part = [];
          continue;
        }
        top.part.push({ v: '\u0000and', t: 'p' });
        continue;
      }
    }
    if (k.t === 'p' && k.v === ',' && top.clause !== 'expr') {
      top.part = [];
      continue;
    }
    top.part.push(k);
  }
  return stack;
}

function score(label: string, word: string): number {
  if (!word) return 1;
  const l = label.toLowerCase();
  if (l.startsWith(word)) return 3;
  // "sid" finds session_id: the start of any _-separated part
  if (l.split(/[_ .]/).some((p) => p.startsWith(word))) return 2;
  return l.includes(word) ? 1 : 0;
}

function rank(items: Suggestion[], word: string, max: number): Suggestion[] {
  const w = word.toLowerCase();
  const seen = new Set<string>();
  return items
    .map((s, i) => ({ s, i, n: score(s.label, w) }))
    .filter((x) => x.n > 0 && x.s.label.toLowerCase() !== w)
    .sort((a, b) => b.n - a.n || a.i - b.i)
    .map((x) => x.s)
    .filter((s) => {
      const k = `${s.kind === 'keyword' ? 'k' : 'x'}:${s.label.toLowerCase()}`;
      if (seen.has(k)) return false;
      seen.add(k);
      return true;
    })
    .slice(0, max);
}

function columnItems(pool: CatalogTable[]): Suggestion[] {
  const seen = new Map<string, Suggestion>();
  for (const t of pool) {
    for (const c of t.columns) {
      const had = seen.get(c.name);
      if (had) {
        if (!had.detail?.endsWith('several tables') && pool.length > 1) had.detail = `${c.type} · several tables`;
      } else {
        seen.set(c.name, { label: c.name, insert: c.name, kind: 'column', detail: pool.length > 1 ? `${c.type} · ${t.name}` : c.type });
      }
    }
  }
  return [...seen.values()];
}

/**
 * Suggestions for the caret at `pos`. `forced` is an explicit request (Ctrl+Space).
 */
export function complete(text: string, pos: number, catalog: Catalog, forced = false): Completion | null {
  const before = text.slice(0, pos);
  const wm = /[A-Za-z_$][\w$]*$/.exec(before);
  const word = wm ? wm[0] : '';
  const from = pos - word.length;
  const head = before.slice(0, from);
  const { region, tokens } = scan(head);
  if (region === 'comment') return null;
  const refs = referenced(text, catalog);

  if (region === 'string') {
    // country = 'In|   ·   device in ('mobile', 'ta|   ·   path like '/pr|
    const m = /([a-z_][\w.]*)\s*(?:=|!=|<>|not\s+like|not\s+ilike|like|ilike|(?:not\s+)?in\s*\((?:\s*'[^']*'\s*,)*)\s*'([^']*)$/i.exec(before);
    if (!m) return null;
    const parts = m[1].toLowerCase().split('.');
    const field = parts[parts.length - 1];
    const named = parts.length > 1 ? refs.get(parts[0]) : undefined;
    const pools = named ? [named] : refs.size ? [...new Set(refs.values())] : catalog.filter((t) => t.core);
    const d = pools.find((x) => x.dataset?.fields.some((f) => f.name === field && f.type === 'string'))?.dataset;
    if (!d) return null;
    return { from: pos - m[2].length, to: pos, items: [], passive: false, values: { dataset: d.name, field, q: m[2].replace(/%/g, '') } };
  }

  const upper = /\b(SELECT|FROM|WHERE|WITH|GROUP BY|ORDER BY)\b/.test(text);
  const done = (items: Suggestion[], max = 12): Completion | null => {
    const ranked = rank(items, word, word ? max : 60).map((s) => (upper && s.kind === 'keyword' ? { ...s, label: s.label.toUpperCase(), insert: s.insert.toUpperCase() } : s));
    return ranked.length ? { from, to: pos, items: ranked, passive: !word && !forced } : null;
  };

  // alias.column
  const dot = /([A-Za-z_]\w*)\.$/.exec(head);
  if (dot) {
    const t = refs.get(dot[1].toLowerCase());
    if (!t) return null;
    const r = done(t.columns.map<Suggestion>((c) => ({ label: c.name, insert: c.name, kind: 'column', detail: c.type })), 40);
    return r && { ...r, passive: false };
  }

  const stack = levels(tokens);
  const top = stack[stack.length - 1];
  const prev = tokens[tokens.length - 1] as Token | undefined;
  const p = prev?.v ?? '';
  const core = catalog.filter((t) => t.core);
  const tables: Suggestion[] = [
    ...core.map<Suggestion>((t) => ({ label: t.name, insert: `${t.name} `, kind: 'table', detail: t.detail })),
    ...withBlocks(text, catalog),
    // the internal tables are many: only when a name is being typed
    ...(word ? catalog.filter((t) => !t.core).map<Suggestion>((t) => ({ label: t.name, insert: `${t.name} `, kind: 'table', detail: t.detail })) : []),
  ];
  const pool = refs.size ? [...new Set(refs.values())].filter((t) => t.columns.length) : core;
  const columns = columnItems(pool.length ? pool : core);
  const functions = FUNCTIONS.map<Suggestion>(([name, detail]) => ({ label: name, insert: `${name}(|)`, kind: 'function', detail }));
  const generic = GENERIC_KEYWORDS.map((k) => kw(k));
  const hasFrom = /\bfrom\b/i.test(text);

  // two-word keywords and fixed continuations
  if (prev?.t === 'w') {
    if (p === 'group' || p === 'order' || p === 'partition') return done([kw('by')]);
    if (['left', 'right', 'inner', 'full', 'cross', 'outer'].includes(p)) return done([kw('join')]);
    if (p === 'union') return done([kw('all'), kw('select')]);
    if (p === 'is') return done([kw('null'), kw('not null')]);
    if (p === 'as' && top.clause !== 'with') return null; // a name of the writer's own
    if (p === 'with') return null;
    if (p === 'from' || p === 'join') return done(tables, 14);
    if (p === 'in') return done([kw('(', 'a list or a subquery', '(|)')]);
    if (p === 'case') return done([kw('when')]);
  }
  if (top.clause === 'from' && p === ',') return done(tables, 14);

  const wantsValue = !prev || (prev.t === 'w' && WANTS_VALUE.has(p)) || (prev.t === 'p' && p !== ')' && !(p === '*' && top.part.length === 1));
  const value = (first: Suggestion[] = []) => done([...first, ...columns, ...functions, ...BINDS, ...(word ? [...tables.filter((t) => t.detail !== undefined && core.some((c) => c.name === t.label)), ...generic] : [])]);
  // a continuation is a short, exact list: a word typed here may be an alias, so only
  // offer keywords that start with it
  const next = (items: Suggestion[]) => {
    if (!word) return done(items);
    const w = word.toLowerCase();
    return done(items.filter((s) => s.label.startsWith(w)));
  };
  const after = {
    from: [kw('where'), kw('join'), kw('left join'), kw('group by'), kw('order by'), kw('limit')],
    where: [kw('group by'), kw('order by'), kw('limit')],
    group: [kw('having'), kw('order by'), kw('limit')],
    having: [kw('order by'), kw('limit')],
  };

  switch (top.clause) {
    case 'start':
      if (!prev || p === ';' || p === 'all' || p === 'union') return done([kw('select'), kw('with')]);
      return word ? done([...generic, ...functions]) : null;
    case 'with':
      if (p === ')') return next([kw('select')]);
      return word ? done([kw('as', undefined, 'as (|)'), kw('select')]) : null;
    case 'select':
      if (wantsValue) return value([...(p === 'select' ? [kw('*', 'every column', hasFrom ? '* ' : '* from '), kw('distinct')] : []), { label: 'count(*)', insert: 'count(*) ', kind: 'function', detail: 'number of rows' }]);
      return next([...(hasFrom ? [] : [kw('from')]), kw('as')]);
    case 'from':
      if (top.joining && top.part.length) return next([kw('on'), kw('using', undefined, 'using (|)'), kw('as')]);
      if (top.part.length) return next([...after.from, kw('as')]);
      return done(tables, 14);
    case 'on':
    case 'where':
    case 'having': {
      if (wantsValue) {
        const empty = top.part.length === 0;
        return value([...(top.clause === 'where' && empty && !/\$from/.test(text) && columns.some((c) => c.label === 'ts') ? [TS_RANGE] : []), ...(empty ? [kw('not')] : [])]);
      }
      if (!top.part.some((k) => COMPARES.has(k.v))) return next(OPERATORS);
      const more = top.clause === 'on' ? after.from : top.clause === 'where' ? after.where : after.having;
      return next([kw('and'), kw('or'), ...more]);
    }
    case 'group':
      if (wantsValue) return value([kw('all', 'every column that is not aggregated')]);
      return next(after.group);
    case 'order':
      if (wantsValue) return value();
      if (p === 'desc' || p === 'asc') return next([kw('limit'), kw('nulls last')]);
      return next([kw('desc'), kw('asc'), kw('limit')]);
    case 'limit':
      if (prev?.t === 'n') return next([kw('offset')]);
      return word ? null : done(['10', '100', '1000'].map((n) => ({ label: n, insert: n, kind: 'snippet' })));
    case 'expr':
      // inside brackets: a subquery may start here, otherwise a value
      if (p === '(') return value([kw('select'), kw('distinct'), kw('*', 'every row', '*')]);
      if (wantsValue) return value();
      return word ? done([...generic, ...columns, ...functions]) : null;
  }
  return null;
}

/** A value from the server as a suggestion that also closes the string. */
export function valueSuggestion(value: string, count: number): Suggestion {
  return { label: value, insert: value.replace(/'/g, "''"), kind: 'value', detail: count.toLocaleString('en-US') };
}
