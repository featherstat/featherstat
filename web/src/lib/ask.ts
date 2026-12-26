// Turn a typed phrase such as "signups by country last 30 days" into a sentence-builder
// question. Plain, deterministic keyword matching against the measure names, the field labels
// and values the server has seen — no language model. The caller shows the interpreted sentence
// before running it, so the user sees what was understood.
import type { Clause } from './filterLang';
import type { WidgetDisplay } from '../api/types';
import {
  displayOf, filterFields, makeSentence, splitFields, thingOf, queryOf, valueLabel, VIZ_OPTIONS,
  type MeasureTerm, type Sentence, type VizId, type Vocabulary,
} from './measures';
import { widgetDef } from './widgets';

/** Values worth recognising in a phrase: lower-cased value (or country name) → where it lives. */
export type KnownValues = Map<string, { dataset: string; field: string; value: string }[]>;

export interface Interpretation {
  sentence: Sentence;
  viz: VizId;
  /** A relative range such as `30d`, when the phrase named one. */
  range?: string;
  /** Words that matched nothing; shown so a wrong reading is easy to spot. */
  leftover: string[];
  /** True when a measure was named (rather than assumed from a field or value). */
  namedMeasure: boolean;
}

const norm = (s: string): string => s.toLowerCase().replace(/[“”"'?!,;()]/g, ' ').replace(/\s+/g, ' ').trim();
const compact = (s: string): string => s.toLowerCase().replace(/[^a-z0-9]/g, '');
const singular = (s: string): string => (s.length > 3 ? s.replace(/ies$/, 'y').replace(/(ch|sh|x|s)es$/, '$1').replace(/s$/, '') : s);
const same = (a: string, b: string): boolean => {
  const x = compact(a);
  const y = compact(b);
  return !!x && (x === y || singular(x) === singular(y));
};

const STOP = new Set(['show', 'me', 'the', 'of', 'number', 'how', 'many', 'much', 'count', 'a', 'an', 'in', 'from', 'on', 'for', 'with', 'where', 'and', 'is', 'are', 'was', 'were', 'what', 'which', 'do', 'does', 'did', 'we', 'our', 'get', 'got', 'have', 'had', 'to', 'at', 'only', 'that', 'total', 'all', 'my', 'equals', 'vs', 'please', 'chart', 'graph', 'it', 'there', 'who', 'using', 'use', 'this']);

const UNIT: Record<string, string> = { minute: 'm', min: 'm', hour: 'h', hr: 'h', day: 'd', week: 'w', month: 'd', year: 'd' };
const UNIT_MULT: Record<string, number> = { month: 30, year: 365 };

/** Other words people use for standard fields. Only tried when the field exists. */
const FIELD_WORDS: Record<string, string[]> = {
  path: ['page', 'pages', 'url', 'urls'],
  referrer_host: ['referrer', 'referrers', 'referring site', 'site that links'],
  utm_campaign: ['campaign', 'campaigns'],
  os: ['operating system', 'operating systems', 'platform os'],
  lang: ['language', 'languages'],
  route: ['endpoint', 'endpoints', 'routes'],
  host: ['server', 'servers', 'machine', 'hosts'],
  country: ['countries', 'nation'],
  device: ['devices', 'device type'],
  // `source` is where a visit came from (label: Traffic source); `origin` is the part of the
  // project that sent the row (label: Source); `site` is the project.
  source: ['traffic sources', 'acquisition source', 'referral source', 'visit source'],
  origin: ['sources'],
  site: ['projects', 'product', 'products'],
  status_class: ['status'],
  entry_path: ['landing page', 'landing pages', 'entry page'],
  exit_path: ['exit page', 'exit pages'],
  name: ['event', 'event name', 'metric name'],
};

const VIZ_WORDS: [RegExp, VizId][] = [
  [/\b(?:as |in )?(?:a |an )?(?:world )?map\b/, 'map'],
  [/\b(?:as |in )?(?:a )?table\b/, 'table'],
  [/\b(?:as |in )?(?:a )?(?:donut|pie)(?: chart)?\b/, 'pie'],
  [/\b(?:as )?(?:a )?(?:line|line chart|trend|over time|per day|per hour|daily|hourly|timeline)\b/, 'line'],
  [/\b(?:as )?(?:a )?(?:big |single )?number\b/, 'number'],
  [/\b(?:as )?(?:a )?(?:bar list|bars|bar chart|ranking|ranked)\b/, 'toplist'],
];

function takeTime(text: string): { text: string; range?: string } {
  let range: string | undefined;
  let out = text.replace(/\b(?:(?:over|in|for|during) )?(?:the )?(?:last|past|previous) (\d+)? ?(minute|min|hour|hr|day|week|month|year)s?\b/, (_m, n: string | undefined, u: string) => {
    range = `${Number(n ?? 1) * (UNIT_MULT[u] ?? 1)}${UNIT[u]}`;
    return ' ';
  });
  if (!range) {
    out = out.replace(/\b(today|yesterday|this week|this month|this year|last (\d+)([mhdw]))\b/, (_m, w: string, n?: string, u?: string) => {
      range = n && u ? `${n}${u}` : w === 'today' ? '24h' : w === 'yesterday' ? '2d' : w === 'this week' ? '7d' : w === 'this month' ? '30d' : '365d';
      return ' ';
    });
  }
  if (!range) {
    out = out.replace(/(?:^| )(\d+)([mhdw])(?= |$)/, (_m, n: string, u: string) => {
      range = `${n}${u}`;
      return ' ';
    });
  }
  return { text: out, range };
}

interface MeasureWord {
  phrase: string;
  term: MeasureTerm;
}

function measureWords(vocab: Vocabulary): MeasureWord[] {
  const out: MeasureWord[] = [];
  for (const n of vocab.named) {
    out.push({ phrase: n.label, term: n.term });
    for (const k of n.keywords ?? []) if (k.includes(' ') || k.length > 4) out.push({ phrase: `${k} rate`, term: n.term });
  }
  for (const t of vocab.things) {
    out.push({ phrase: t.label.replace(/\s*\(.*\)$/, '').replace(/"/g, ''), term: { sel: { thing: t.id } } });
    const paren = /\((\w+)\)$/.exec(t.label);
    if (paren) out.push({ phrase: paren[1], term: { sel: { thing: t.id } } });
    if (t.id.startsWith('event:')) out.push({ phrase: t.id.slice(6).replace(/[_-]+/g, ' '), term: { sel: { thing: t.id } } });
    for (const k of t.keywords ?? []) if (k.length > 2 && k !== 'event' && k !== 'metric') out.push({ phrase: k, term: { sel: { thing: t.id } } });
  }
  return out;
}

const AGG_WORDS: Record<string, string> = { average: 'avg', avg: 'avg', mean: 'avg', median: 'p50', p50: 'p50', p75: 'p75', p90: 'p90', p95: 'p95', p99: 'p99', max: 'max', maximum: 'max', highest: 'max', peak: 'max', min: 'min', minimum: 'min', lowest: 'min' };

/** The longest run of words that names a measure; label matches beat keyword matches. */
function findMeasure(words: string[], vocab: Vocabulary): { term: MeasureTerm; at: number; len: number } | null {
  const list = measureWords(vocab);
  for (let len = Math.min(5, words.length); len >= 1; len--) {
    for (let at = 0; at + len <= words.length; at++) {
      const phrase = words.slice(at, at + len).join(' ');
      if (len === 1 && (STOP.has(phrase) || phrase.length < 3)) continue;
      const hit = list.find((m) => same(m.phrase, phrase));
      if (hit) return { term: hit.term, at, len };
    }
  }
  return null;
}

function findField(phrase: string, fields: { name: string; label: string }[]): string | null {
  // the label first: "source" is the field labelled Source (`origin`), not the key `source`
  for (const f of fields) if (same(f.label, phrase)) return f.name;
  for (const f of fields) if (same(f.name, phrase)) return f.name;
  for (const f of fields) if ((FIELD_WORDS[f.name] ?? []).some((w) => same(w, phrase))) return f.name;
  return null;
}

/** Build the lookup of known values from rows of (dataset, field, value). */
export function knownValues(rows: { dataset: string; field: string; value: string }[]): KnownValues {
  const map: KnownValues = new Map();
  const add = (key: string, v: { dataset: string; field: string; value: string }) => {
    const k = key.toLowerCase().trim();
    if (k.length < 2) return;
    const list = map.get(k) ?? [];
    if (!list.some((x) => x.dataset === v.dataset && x.field === v.field)) list.push(v);
    map.set(k, list);
  };
  for (const r of rows) {
    add(r.value, r);
    const label = valueLabel(r.field, r.value);
    if (label !== r.value) add(label, r);
  }
  return map;
}

export function interpret(input: string, vocab: Vocabulary, values: KnownValues = new Map()): Interpretation | null {
  let text = ` ${norm(input)} `;
  if (text.trim().length < 3) return null;

  const time = takeTime(text);
  text = time.text;

  let compare = false;
  text = text.replace(/\b(?:compared? (?:with|to) (?:the )?(?:previous|last|prior)(?: period)?|vs\.? (?:the )?(?:previous|last|prior)(?: period)?|compared?|week over week|day over day)\b/, () => {
    compare = true;
    return ' ';
  });

  let viz: VizId | undefined;
  for (const [re, id] of VIZ_WORDS) {
    if (re.test(text)) {
      viz = id;
      text = text.replace(re, ' ');
      break;
    }
  }
  let limit: number | undefined;
  let order: 'asc' | undefined;
  text = text.replace(/\b(top|bottom) (\d+)\b/, (_m, w: string, n: string) => {
    limit = Math.max(1, Math.min(1000, Number(n)));
    if (w === 'bottom') order = 'asc';
    return ' ';
  });

  // an aggregation word right before a value measure: "p99 response time", "average visit duration"
  let agg: string | undefined;
  let words = text.trim().split(' ').filter(Boolean);
  const found = findMeasure(words, vocab);
  let term: MeasureTerm | null = found?.term ?? null;
  if (found) {
    const before = words[found.at - 1];
    if (before && AGG_WORDS[before]) {
      agg = AGG_WORDS[before];
      words.splice(found.at - 1, found.len + 1);
    } else words.splice(found.at, found.len);
    const t = thingOf(vocab, found.term.sel.thing);
    if (agg && t?.kind === 'value' && !found.term.per) term = { sel: { thing: t.id, how: { agg } } };
    if (!found.term.per && t?.kind === 'rows' && /\bper second\b/.test(words.join(' '))) {
      term = { sel: { thing: t.id, how: { agg: 'rate' } } };
      words = words.join(' ').replace(/\bper second\b/, ' ').split(' ').filter(Boolean);
    }
  }

  // splits: "by country", "per device", "split by source and browser", "for each page"
  const rest = ` ${words.join(' ')} `;
  const splitRaw: string[] = [];
  let remaining = rest.replace(/ (?:split by|broken down by|grouped by|group by|for each|by|per) ([a-z0-9_. ]+?)(?= (?:in|from|on|for|with|where|over|as) | $)/g, (_m, list: string) => {
    for (const part of list.split(/ and | by /)) splitRaw.push(part.trim());
    return ' ';
  });

  // Which dataset are we in? The measure decides; without one, the first field or value that matches does.
  const datasetOfTerm = (t: MeasureTerm | null) => (t ? thingOf(vocab, t.sel.thing)?.dataset : undefined);
  const defaultFor = (ds: string): MeasureTerm | null => {
    if (ds === 'events' && vocab.things.some((t) => t.id === 'visitors')) return { sel: { thing: 'visitors' } };
    const t = vocab.things.find((x) => x.dataset === ds && x.kind === 'rows' && !x.filter);
    return t ? { sel: { thing: t.id } } : null;
  };
  if (!term) {
    for (const ds of vocab.schema.datasets) {
      const fields = filterFields(vocab, [ds.name]);
      if (splitRaw.some((p) => findField(p, fields))) {
        term = defaultFor(ds.name);
        if (term) break;
      }
    }
  }
  const leftoverWords = remaining.trim().split(' ').filter((w) => w && !STOP.has(w));
  if (!term) {
    // a bare known value: "mobile", "germany"
    for (const w of leftoverWords) {
      const hit = values.get(w)?.[0];
      if (hit) {
        term = defaultFor(hit.dataset);
        if (term) break;
      }
    }
  }
  if (!term) return null;

  const ds = datasetOfTerm(term)!;
  const query = queryOf(vocab, makeSentence({ terms: [term] }), 'timeseries');
  const canSplit = splitFields(vocab, query);
  const canFilter = filterFields(vocab, [...new Set(query.series.map((s) => s.dataset))]);
  const splitBy: string[] = [];
  const leftover: string[] = [];
  for (const p of splitRaw) {
    const f = findField(p, canSplit);
    if (f && !splitBy.includes(f)) splitBy.push(f);
    else if (!f) leftover.push(`by ${p}`);
  }

  // filters: "country is india", "device = mobile", "in germany", bare known values
  const filters: Clause[] = [];
  const addFilter = (field: string, value: string, neg = false) => {
    const op = neg ? 'is_not' : 'is';
    const have = filters.find((c) => c.field === field && c.op === op);
    if (have) have.values.push(value);
    else filters.push({ field, op, values: [value] });
  };
  const resolveValue = (field: string, raw: string): string => {
    const hit = values.get(raw)?.find((v) => v.field === field);
    return hit ? hit.value : raw;
  };
  remaining = remaining.replace(/ ([a-z_.]+(?: [a-z]+)?) (is not|isn't|is|=|:|equals) ([a-z0-9_.\-/]+)(?= |$)/g, (m, f: string, op: string, v: string) => {
    const field = findField(f, canFilter);
    if (!field) return m;
    addFilter(field, resolveValue(field, v), op === 'is not' || op === "isn't");
    return ' ';
  });
  const tokens = remaining.trim().split(' ').filter(Boolean);
  for (let i = 0; i < tokens.length; i++) {
    let matched = false;
    // longest first: "united states", "new york"
    for (let len = Math.min(3, tokens.length - i); len >= 1 && !matched; len--) {
      const phrase = tokens.slice(i, i + len).join(' ');
      if (len === 1 && STOP.has(phrase)) break;
      const hit = values.get(phrase)?.find((v) => v.dataset === ds && canFilter.some((f) => f.name === v.field)) ?? values.get(phrase)?.find((v) => canFilter.some((f) => f.name === v.field));
      if (hit) {
        const neg = tokens[i - 1] === 'not' || tokens[i - 1] === 'except' || tokens[i - 1] === 'without';
        addFilter(hit.field, hit.value, neg);
        i += len - 1;
        matched = true;
      }
    }
    if (!matched && !STOP.has(tokens[i]) && !['not', 'except', 'without'].includes(tokens[i])) leftover.push(tokens[i]);
  }

  if (!viz) viz = splitBy.length ? 'toplist' : 'line';
  if (viz === 'map' && !(splitBy.length === 1 && splitBy[0] === 'country')) {
    if (canSplit.some((f) => f.name === 'country')) splitBy.splice(0, splitBy.length, 'country');
    else viz = 'toplist';
  }
  if ((viz === 'toplist' || viz === 'pie' || viz === 'table') && !splitBy.length) viz = limit ? 'line' : viz === 'table' ? 'line' : 'number';
  if (viz === 'number' && splitBy.length) viz = 'toplist';
  const tableLike = viz === 'toplist' || viz === 'pie' || viz === 'table' || viz === 'map';
  const sentence = makeSentence({
    terms: [term],
    filters,
    splitBy,
    compare: compare && viz !== 'pie' && viz !== 'map',
    limit: limit ?? (viz === 'map' ? 300 : tableLike ? (viz === 'pie' ? 6 : 10) : undefined),
    order,
  });
  return { sentence, viz, range: time.range, leftover, namedMeasure: !!found };
}

/** Link that opens Explore with this sentence filled in (and, optionally, a time range). */
export function exploreHref(vocab: Vocabulary, sentence: Sentence, viz: VizId, range?: string): string {
  const opt = VIZ_OPTIONS.find((v) => v.id === viz) ?? VIZ_OPTIONS[0];
  const query = queryOf(vocab, sentence, widgetDef(opt.type).shape!, 'explore');
  const display: WidgetDisplay = { ...(opt.type === 'timeseries' ? { style: opt.style ?? 'line', stacked: !!opt.stacked } : {}), ...displayOf(vocab, sentence) };
  return `/explore?q=${encodeURIComponent(JSON.stringify({ query, viz: opt.type, display }))}${range ? `&range=${range}` : ''}`;
}
