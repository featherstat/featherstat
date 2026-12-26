// The plain-word vocabulary of the sentence builder and its two-way mapping to a §3 Query.
//
//   thing   what is measured: "pageviews", "response time", "system.cpu.user" — a dataset plus the
//           filter that defines it (and, for values, the field)
//   how     the aggregation in words: "the number of", "the 95th percentile", "visitors with"
//   term    a thing with its how, optionally divided by another ("sign-ups per 100 visitors")
//
// A Sentence is only a reading of a Query: `describe` derives it, `applySentence` writes an edited
// one back. Nothing is stored beside the query, so the sentence and the advanced builder always
// edit the same object. Things are bound to the standard field names but checked against the
// runtime schema, and event names, metric names and free-form keys come from the server.
import type { Query, QueryFormula, QuerySeries, Schema, SchemaDataset, SchemaField, SeriesStyle, Unit, WidgetDisplay } from '../api/types';
import { andFilters, clauseKey, formatFilter, OP_WORDS, parseFilter, type Clause } from './filterLang';
import type { ExploreViz } from './widgets';

export type MeasureGroup = 'Product' | 'Services' | 'Servers';
export const MEASURE_GROUPS: MeasureGroup[] = ['Product', 'Services', 'Servers'];

export interface CatalogData {
  /** Event names seen, most frequent first. */
  events: string[];
  /** Metric names seen. */
  metrics: string[];
  /** Free-form keys per dataset, already prefixed: `props.plan`. */
  keys: Record<string, string[]>;
}

export const EMPTY_CATALOG: CatalogData = { events: [], metrics: [], keys: {} };

/** Events the tracker sends without any code on the site. */
export const STANDARD_EVENTS = ['pageview', 'engage', 'web_vital', 'outbound', 'download', 'js_error'];

export interface Thing {
  id: string;
  /** Plural noun in lower case, as it reads in a sentence. */
  label: string;
  group: MeasureGroup;
  /** rows: countable rows · value: a numeric field of rows · fixed: one fixed aggregation. */
  kind: 'rows' | 'value' | 'fixed';
  dataset: string;
  /** The filter that defines the thing (canonical text). */
  filter?: string;
  field?: string;
  /** fixed: the aggregation; value: the default one. */
  agg?: string;
  /** The stored value is a 0..1 fraction shown as a percentage. */
  scale?: 100;
  unit?: Unit;
  /** A fall is good news (latency, error and bounce rates). */
  invert?: boolean;
  keywords?: string[];
  hint?: string;
  /** Ids of named measures worth asking next. */
  related?: string[];
}

export interface How {
  agg: string;
  field?: string;
}

export interface MeasureSel {
  thing: string;
  how?: How;
}

export interface MeasureTerm {
  sel: MeasureSel;
  /** "divided by": per 1 or per 100 of another measure. */
  per?: { sel: MeasureSel; scale: 1 | 100 };
  /** A label typed by hand in the advanced builder; kept until the measure changes. */
  label?: string;
}

export interface NamedMeasure {
  id: string;
  label: string;
  group: MeasureGroup;
  keywords?: string[];
  hint?: string;
  term: MeasureTerm;
}

export interface Sentence {
  terms: MeasureTerm[];
  /** The filter as clauses; null when it uses OR / grouping the picker cannot show. */
  filters: Clause[] | null;
  /** The same filter as text — always complete. */
  filterText: string;
  splitBy: string[];
  limit?: number;
  order?: 'asc';
  compare: boolean;
}

export interface Described {
  /** False when the query uses something the sentence cannot show; `sentence.terms` is then empty. */
  ok: boolean;
  sentence: Sentence;
  reasons: string[];
}

export interface Vocabulary {
  schema: Schema;
  catalog: CatalogData;
  things: Thing[];
  named: NamedMeasure[];
}

// ------------------------------------------------------------------ words

const VALUE_AGGS = ['avg', 'p50', 'p75', 'p90', 'p95', 'p99', 'max', 'min', 'sum'];

const AGG_LONG: Record<string, string> = {
  avg: 'the average', sum: 'the total', min: 'the lowest', max: 'the highest',
  p50: 'the median', p75: 'the 75th percentile', p90: 'the 90th percentile', p95: 'the 95th percentile', p99: 'the 99th percentile',
};
const AGG_SHORT: Record<string, string> = {
  avg: 'average', sum: 'total', min: 'lowest', max: 'highest', p50: 'median', p75: 'p75', p90: 'p90', p95: 'p95', p99: 'p99',
};

export const cap = (s: string): string => (/^p\d\d\b/.test(s) || !s ? s : s[0].toUpperCase() + s.slice(1));
/** "Country" → "country", but "UTM source" and "OS" keep their capitals. */
const lowerFirst = (s: string): string => (s.length > 1 && /[A-Z]/.test(s[0]) && /[a-z ]/.test(s[1]) ? s[0].toLowerCase() + s.slice(1) : s);

const EVENT_WORDS: Record<string, string> = {
  pageview: 'pageviews', engage: 'engagement pings', web_vital: 'web vital samples', outbound: 'outbound link clicks',
  download: 'file downloads', js_error: 'JavaScript errors', signup: 'sign-ups', sign_up: 'sign-ups', signed_up: 'sign-ups',
  login: 'logins', log_in: 'logins', search: 'searches', purchase: 'purchases',
};

/** `signup` → "sign-ups", `export` → "exports", `report_viewed` → `"report viewed" events`. */
export function eventLabel(name: string): string {
  const known = EVENT_WORDS[name.toLowerCase()];
  if (known) return known;
  const words = name.replace(/[_.\-:/]+/g, ' ').replace(/([a-z])([A-Z])/g, '$1 $2').trim().toLowerCase();
  if (!words) return `"${name}" events`;
  if (!words.includes(' ') && /^[a-z]+$/.test(words)) return /(s|x|ch|sh)$/.test(words) ? `${words}es` : /[^aeiou]y$/.test(words) ? `${words.slice(0, -1)}ies` : `${words}s`;
  return `"${words}" events`;
}

function fieldUnit(name: string): Unit {
  if (/(_ms|\.ms)$|^duration|latency/.test(name)) return 'ms';
  if (/bytes/.test(name)) return 'bytes';
  if (name === 'scroll') return '%';
  return '';
}

export function metricUnit(name: string): Unit {
  const n = name.toLowerCase();
  if (/(pct|percent)/.test(n) || /\.cpu\.(user|system|idle|iowait)$/.test(n)) return '%';
  if (/bytes/.test(n)) return 'bytes';
  if (/(_ms|\.ms)$|latency|duration/.test(n)) return 'ms';
  if (/per_s(ec)?$|_rps$/.test(n)) return '/s';
  return '';
}

let regionNames: Intl.DisplayNames | null | undefined;
/** "IN" → "India" for the country field; anything else is returned as is. */
export function valueLabel(field: string, value: string): string {
  if (value === '') return '(empty)';
  if (field !== 'country' || !/^[A-Z]{2}$/.test(value)) return value;
  if (regionNames === undefined) {
    try {
      regionNames = new Intl.DisplayNames(['en'], { type: 'region' });
    } catch {
      regionNames = null;
    }
  }
  try {
    return regionNames?.of(value) ?? value;
  } catch {
    return value;
  }
}

// -------------------------------------------------------------- vocabulary

const datasetOf = (schema: Schema, name: string): SchemaDataset | undefined => schema.datasets.find((d) => d.name === name);

function hasField(ds: SchemaDataset | undefined, name: string): boolean {
  if (!ds) return false;
  if (ds.fields.some((f) => f.name === name)) return true;
  return !!ds.json_field && name.startsWith(`${ds.json_field}.`);
}

/** A thing is offered only when its dataset and every field it touches exist in the schema. */
function valid(schema: Schema, t: Thing): boolean {
  const ds = datasetOf(schema, t.dataset);
  if (!ds) return false;
  if (t.field && !hasField(ds, t.field)) return false;
  const clauses = parseFilter(t.filter);
  return !!clauses && clauses.every((c) => c.field === '' || hasField(ds, c.field));
}

function eventThing(name: string): Thing {
  const std = STANDARD_EVENTS.includes(name);
  return {
    id: `event:${name}`, label: eventLabel(name), group: 'Product', kind: 'rows', dataset: 'events', filter: formatFilter([{ field: 'name', op: 'is', values: [name] }]),
    keywords: [name, name.replace(/[_-]+/g, ' '), name.replace(/[_-]+/g, ''), 'event'],
    hint: std ? 'Recorded by the tracker' : `Event "${name}"`,
    related: std ? [] : [`conv:${name}`],
  };
}

function metricThing(name: string): Thing {
  return {
    id: `metric:${name}`, label: name, group: 'Servers', kind: 'value', dataset: 'metrics', field: 'value', agg: 'avg',
    filter: formatFilter([{ field: 'name', op: 'is', values: [name] }]), unit: metricUnit(name),
    keywords: [...name.split(/[._\-/]+/), 'metric'], hint: 'Metric',
  };
}

const STATIC_THINGS: Thing[] = [
  // Product
  { id: 'visitors', label: 'visitors', group: 'Product', kind: 'fixed', dataset: 'events', agg: 'uniq', filter: 'name:pageview', keywords: ['people', 'unique', 'users', 'audience', 'traffic'], hint: 'People who viewed a page, counted once a day', related: ['pageviews', 'bounce_rate', 'views_per_visitor'] },
  { id: 'pageviews', label: 'pageviews', group: 'Product', kind: 'rows', dataset: 'events', filter: 'name:pageview', keywords: ['page views', 'views', 'hits', 'pages'], related: ['visitors', 'views_per_visitor', 'bounce_rate'] },
  { id: 'sessions', label: 'sessions', group: 'Product', kind: 'rows', dataset: 'sessions', keywords: ['visits'], hint: 'One visit, from the first page to the last', related: ['bounce_rate', 'visit_duration', 'pages_per_visit'] },
  { id: 'bounce_rate', label: 'bounce rate', group: 'Product', kind: 'fixed', dataset: 'sessions', agg: 'avg', field: 'bounce', scale: 100, unit: '%', invert: true, keywords: ['bounces', 'left'], hint: 'Share of visits that saw one page and left', related: ['visit_duration', 'sessions'] },
  { id: 'visit_duration', label: 'visit duration', group: 'Product', kind: 'value', dataset: 'sessions', field: 'duration_ms', agg: 'avg', unit: 'ms', keywords: ['session length', 'time on site', 'time spent'], related: ['bounce_rate', 'pages_per_visit'] },
  { id: 'pages_per_visit', label: 'pages per visit', group: 'Product', kind: 'value', dataset: 'sessions', field: 'pageviews', agg: 'avg', keywords: ['depth', 'pages per session'], related: ['visit_duration', 'bounce_rate'] },
  { id: 'signed_in_users', label: 'signed-in users', group: 'Product', kind: 'fixed', dataset: 'events', agg: 'uniq', field: 'user_id', filter: 'user_id:*', keywords: ['accounts', 'identified', 'logged in', 'active users'], hint: 'Accounts the site identified, counted once', related: ['visitors'] },
  { id: 'engaged_time', label: 'time on page', group: 'Product', kind: 'value', dataset: 'events', field: 'duration_ms', agg: 'sum', filter: 'name:engage', unit: 'ms', keywords: ['engagement', 'time spent', 'attention', 'reading time'], hint: 'Time the page was visible', related: ['time_per_visitor'] },
  { id: 'scroll_depth', label: 'scroll depth', group: 'Product', kind: 'value', dataset: 'events', field: 'scroll', agg: 'avg', filter: 'name:engage', unit: '%', keywords: ['scrolling', 'read'], hint: 'How far down the page people got' },
  { id: 'custom_events', label: 'custom events', group: 'Product', kind: 'rows', dataset: 'events', filter: `-name:(${STANDARD_EVENTS.join(' OR ')})`, keywords: ['actions', 'your own events', 'tracked'], hint: 'Everything the site tracks itself' },
  { id: 'lcp', label: 'largest contentful paint (LCP)', group: 'Product', kind: 'value', dataset: 'events', field: 'value', agg: 'p75', filter: 'name:web_vital props.metric:LCP', unit: 'ms', invert: true, keywords: ['web vitals', 'load time', 'page speed', 'lcp'], hint: 'How long the main content takes to show' },
  { id: 'inp', label: 'interaction delay (INP)', group: 'Product', kind: 'value', dataset: 'events', field: 'value', agg: 'p75', filter: 'name:web_vital props.metric:INP', unit: 'ms', invert: true, keywords: ['web vitals', 'responsiveness', 'inp'], hint: 'How long the page takes to react to a tap or click' },
  { id: 'cls', label: 'layout shift (CLS)', group: 'Product', kind: 'value', dataset: 'events', field: 'value', agg: 'p75', filter: 'name:web_vital props.metric:CLS', invert: true, keywords: ['web vitals', 'stability', 'cls'], hint: 'How much the page jumps around while loading' },
  // Services
  { id: 'requests', label: 'requests', group: 'Services', kind: 'rows', dataset: 'requests', keywords: ['calls', 'traffic', 'throughput', 'api'], related: ['error_rate', 'p95_response_time', 'rps'] },
  { id: 'server_errors', label: 'server errors', group: 'Services', kind: 'rows', dataset: 'requests', filter: 'status_class:5xx', keywords: ['5xx', 'failures', 'failed requests', '500'], related: ['error_rate', 'error_logs'] },
  { id: 'client_errors', label: 'client errors', group: 'Services', kind: 'rows', dataset: 'requests', filter: 'status_class:4xx', keywords: ['4xx', '404', 'bad requests'], related: ['client_error_rate'] },
  { id: 'vendor_calls', label: 'vendor calls', group: 'Services', kind: 'rows', dataset: 'requests', filter: 'kind:vendor', keywords: ['outgoing', 'third party', 'external', 'dependencies'], hint: 'Calls your services make to other services' },
  { id: 'response_time', label: 'response time', group: 'Services', kind: 'value', dataset: 'requests', field: 'duration_ms', agg: 'p95', unit: 'ms', invert: true, keywords: ['latency', 'duration', 'slow', 'speed'], related: ['rps', 'error_rate'] },
  { id: 'response_size', label: 'response size', group: 'Services', kind: 'value', dataset: 'requests', field: 'bytes', agg: 'avg', unit: 'bytes', keywords: ['bytes', 'payload', 'bandwidth'] },
  { id: 'log_lines', label: 'log lines', group: 'Services', kind: 'rows', dataset: 'logs', keywords: ['logs', 'messages'], related: ['error_log_share'] },
  { id: 'error_logs', label: 'error log lines', group: 'Services', kind: 'rows', dataset: 'logs', filter: 'level:error', keywords: ['errors', 'exceptions', 'logs'], related: ['error_log_share', 'error_rate'] },
  { id: 'warning_logs', label: 'warning log lines', group: 'Services', kind: 'rows', dataset: 'logs', filter: 'level:warn', keywords: ['warnings', 'logs'] },
  { id: 'uptime', label: 'uptime', group: 'Services', kind: 'fixed', dataset: 'checks', agg: 'avg', field: 'ok', scale: 100, unit: '%', keywords: ['availability', 'up', 'monitors'], hint: 'Share of uptime checks that passed', related: ['failed_checks', 'check_latency'] },
  { id: 'failed_checks', label: 'failed uptime checks', group: 'Services', kind: 'rows', dataset: 'checks', filter: 'ok:0', keywords: ['down', 'outages', 'downtime'], related: ['uptime'] },
  { id: 'check_latency', label: 'uptime check latency', group: 'Services', kind: 'value', dataset: 'checks', field: 'latency_ms', agg: 'avg', unit: 'ms', invert: true, keywords: ['probe', 'ping', 'monitors'] },
  // Servers
  { id: 'hosts', label: 'hosts reporting', group: 'Servers', kind: 'fixed', dataset: 'metrics', agg: 'uniq', field: 'host', keywords: ['servers', 'machines', 'instances'], hint: 'Hosts that sent at least one metric' },
];

function named(id: string, label: string, group: MeasureGroup, term: MeasureTerm, keywords?: string[], hint?: string): NamedMeasure {
  return { id, label, group, term, keywords, hint };
}

const STATIC_NAMED: NamedMeasure[] = [
  named('views_per_visitor', 'pageviews per visitor', 'Product', { sel: { thing: 'pageviews' }, per: { sel: { thing: 'visitors' }, scale: 1 } }, ['depth']),
  named('avg_visit_duration', 'average visit duration', 'Product', { sel: { thing: 'visit_duration', how: { agg: 'avg' } } }, ['session length', 'time on site']),
  named('visits_per_visitor', 'visits per visitor', 'Product', { sel: { thing: 'sessions' }, per: { sel: { thing: 'visitors' }, scale: 1 } }, ['returning', 'frequency']),
  named('time_per_visitor', 'time on page per visitor', 'Product', { sel: { thing: 'engaged_time', how: { agg: 'sum' } }, per: { sel: { thing: 'visitors' }, scale: 1 } }, ['engagement', 'attention']),
  named('rps', 'requests per second', 'Services', { sel: { thing: 'requests', how: { agg: 'rate' } } }, ['throughput', 'rps', 'load']),
  named('error_rate', 'error rate', 'Services', { sel: { thing: 'server_errors' }, per: { sel: { thing: 'requests' }, scale: 100 } }, ['failures', '5xx', 'reliability'], 'Server errors per 100 requests'),
  named('client_error_rate', 'client error rate', 'Services', { sel: { thing: 'client_errors' }, per: { sel: { thing: 'requests' }, scale: 100 } }, ['4xx'], 'Client errors per 100 requests'),
  named('avg_response_time', 'average response time', 'Services', { sel: { thing: 'response_time', how: { agg: 'avg' } } }, ['latency']),
  named('p50_response_time', 'median response time', 'Services', { sel: { thing: 'response_time', how: { agg: 'p50' } } }, ['latency', 'p50']),
  named('p95_response_time', 'p95 response time', 'Services', { sel: { thing: 'response_time', how: { agg: 'p95' } } }, ['latency', 'slow', '95th percentile']),
  named('p99_response_time', 'p99 response time', 'Services', { sel: { thing: 'response_time', how: { agg: 'p99' } } }, ['latency', 'slowest', '99th percentile']),
  named('error_log_share', 'error share of log lines', 'Services', { sel: { thing: 'error_logs' }, per: { sel: { thing: 'log_lines' }, scale: 100 } }, ['logs']),
];

export function buildVocabulary(schema: Schema, catalog: CatalogData = EMPTY_CATALOG): Vocabulary {
  const things = STATIC_THINGS.filter((t) => valid(schema, t));
  const events = datasetOf(schema, 'events');
  if (events && hasField(events, 'name')) {
    for (const name of catalog.events) if (name !== 'pageview' && !things.some((t) => t.id === `event:${name}`)) things.push(eventThing(name));
  }
  const metrics = datasetOf(schema, 'metrics');
  if (metrics && hasField(metrics, 'name') && hasField(metrics, 'value')) for (const name of catalog.metrics) things.push(metricThing(name));
  // Every dataset can be counted and its numeric fields aggregated, whatever the schema holds.
  for (const d of schema.datasets) {
    const covered = things.some((t) => t.dataset === d.name && t.kind === 'rows' && !t.filter);
    if (covered) continue;
    const label = d.name === 'events' ? 'events of any kind' : d.name === 'metrics' ? 'metric samples' : lowerFirst(d.label || d.name);
    things.push({ id: `rows:${d.name}`, label, group: d.name === 'events' || d.name === 'sessions' ? 'Product' : d.name === 'metrics' ? 'Servers' : 'Services', kind: 'rows', dataset: d.name, keywords: [d.name, 'rows', 'all'], hint: d.description || undefined });
  }
  const has = (id: string) => things.some((t) => t.id === id);
  const namedList = STATIC_NAMED.filter((n) => has(n.term.sel.thing) && (!n.term.per || has(n.term.per.sel.thing)));
  if (has('visitors')) {
    for (const name of catalog.events.filter((e) => !STANDARD_EVENTS.includes(e)).slice(0, 12)) {
      namedList.push(named(`conv:${name}`, `${eventLabel(name)} per 100 visitors`, 'Product', { sel: { thing: `event:${name}` }, per: { sel: { thing: 'visitors' }, scale: 100 } }, ['conversion', 'conversion rate', name], 'Conversion rate'));
    }
  }
  return { schema, catalog, things, named: namedList };
}

/** Look a thing up; event and metric ids resolve even when the name is not in the catalog. */
export function thingOf(vocab: Vocabulary, id: string): Thing | undefined {
  const t = vocab.things.find((x) => x.id === id);
  if (t) return t;
  if (id.startsWith('event:') && datasetOf(vocab.schema, 'events')) return eventThing(id.slice(6));
  if (id.startsWith('metric:') && datasetOf(vocab.schema, 'metrics')) return metricThing(id.slice(7));
  return undefined;
}

// -------------------------------------------------------- fields and labels

export interface FieldChoice {
  name: string;
  label: string;
  type: SchemaField['type'];
  /** Dataset to ask for values. */
  dataset: string;
  /** A free-form key (`props.plan`). */
  json?: boolean;
}

export const queryDatasets = (q: Pick<Query, 'series'>): string[] => [...new Set(q.series.map((s) => s.dataset))];

function sharedDatasets(vocab: Vocabulary, datasets: string[]): SchemaDataset[] {
  return datasets.map((n) => datasetOf(vocab.schema, n)).filter((d): d is SchemaDataset => !!d);
}

export function fieldLabel(vocab: Vocabulary, datasets: string[], name: string): string {
  if (name === '') {
    const ds = datasetOf(vocab.schema, datasets[0] ?? '');
    const tf = ds?.fields.find((f) => f.name === ds.text_field);
    return tf ? lowerFirst(tf.label) : 'text';
  }
  const pool = datasets.length ? sharedDatasets(vocab, datasets) : vocab.schema.datasets;
  for (const d of pool) {
    const f = d.fields.find((x) => x.name === name);
    if (f) return lowerFirst(f.label || f.name);
    if (d.json_field && name.startsWith(`${d.json_field}.`)) return name.slice(d.json_field.length + 1);
  }
  return name;
}

/** Fields every dataset in the question has: what a filter can be put on. */
export function filterFields(vocab: Vocabulary, datasets: string[]): FieldChoice[] {
  const sets = sharedDatasets(vocab, datasets);
  if (!sets.length) return [];
  const [first, ...rest] = sets;
  const out: FieldChoice[] = first.fields
    .filter((f) => f.type !== 'id' && rest.every((d) => d.fields.some((x) => x.name === f.name)))
    .map((f) => ({ name: f.name, label: lowerFirst(f.label || f.name), type: f.type, dataset: first.name }));
  if (sets.length === 1 && first.json_field) {
    for (const k of vocab.catalog.keys[first.name] ?? []) out.push({ name: k, label: k.slice(first.json_field.length + 1), type: 'string', dataset: first.name, json: true });
  }
  return out;
}

/** Fields a question can be split by: shared dimensions, minus the ones its measure pins to one value. */
export function splitFields(vocab: Vocabulary, q: Pick<Query, 'series'>): FieldChoice[] {
  const pinned = new Set<string>();
  for (const s of q.series) {
    for (const c of parseFilter(s.filter) ?? []) if (c.op === 'is' && c.values.length === 1) pinned.add(c.field);
  }
  return filterFields(vocab, queryDatasets(q)).filter((f) => !pinned.has(f.name) && f.type !== 'text' && (f.json || isDimension(vocab, f)));
}

function isDimension(vocab: Vocabulary, f: FieldChoice): boolean {
  return datasetOf(vocab.schema, f.dataset)?.fields.find((x) => x.name === f.name)?.role === 'dimension';
}

export function clauseWords(vocab: Vocabulary, datasets: string[], c: Clause): { field: string; op: string; value: string } {
  const field = fieldLabel(vocab, datasets, c.field);
  const vals = c.values.map((v) => valueLabel(c.field, v));
  const value = c.op === 'text' ? `"${vals[0] ?? ''}"` : vals.length > 3 ? `${vals.slice(0, 2).join(', ')} or ${vals.length - 2} more` : vals.length > 1 ? `${vals.slice(0, -1).join(', ')} or ${vals[vals.length - 1]}` : (vals[0] ?? '');
  return { field, op: OP_WORDS[c.op], value };
}

export const clauseText = (vocab: Vocabulary, datasets: string[], c: Clause): string => {
  const w = clauseWords(vocab, datasets, c);
  return `${w.field} ${w.op}${w.value ? ` ${w.value}` : ''}`;
};

// --------------------------------------------------------------- the hows

export interface HowChoice {
  how: How;
  /** As it reads before the thing: "the number of", "the average duration of". */
  label: string;
  group: string;
}

const sameHow = (a: How | undefined, b: How | undefined): boolean => (a?.agg ?? '') === (b?.agg ?? '') && (a?.field ?? '') === (b?.field ?? '');

export function defaultHow(thing: Thing): How | undefined {
  if (thing.kind === 'rows') return { agg: 'count' };
  if (thing.kind === 'value') return { agg: thing.agg ?? 'avg' };
  return undefined;
}

const normSel = (vocab: Vocabulary, sel: MeasureSel): MeasureSel => {
  const t = thingOf(vocab, sel.thing);
  if (!t || t.kind === 'fixed') return { thing: sel.thing };
  return { thing: sel.thing, how: sel.how ?? defaultHow(t) };
};

export function howChoices(vocab: Vocabulary, thing: Thing): HowChoice[] {
  const aggs = new Set(vocab.schema.aggs);
  if (thing.kind === 'fixed') return [];
  if (thing.kind === 'value') {
    return VALUE_AGGS.filter((a) => aggs.has(a)).map((a) => ({ how: { agg: a }, label: AGG_LONG[a], group: '' }));
  }
  const ds = datasetOf(vocab.schema, thing.dataset);
  const out: HowChoice[] = [];
  if (aggs.has('count')) out.push({ how: { agg: 'count' }, label: 'the number of', group: 'Count' });
  if (aggs.has('rate')) out.push({ how: { agg: 'rate' }, label: 'the per-second rate of', group: 'Count' });
  if (ds && aggs.has('uniq')) {
    if (ds.default_uniq) out.push({ how: { agg: 'uniq', field: ds.default_uniq }, label: 'visitors with', group: 'Count' });
    if (ds.fields.some((f) => f.name === 'user_id')) out.push({ how: { agg: 'uniq', field: 'user_id' }, label: 'signed-in users with', group: 'Count' });
    for (const f of ds.fields) {
      if (f.role !== 'dimension' || f.type !== 'string' || f.name === 'user_id') continue;
      out.push({ how: { agg: 'uniq', field: f.name }, label: `the number of different ${lowerFirst(f.label)} values in`, group: 'Different values' });
    }
  }
  for (const f of ds?.fields ?? []) {
    if (f.role !== 'measure' && f.type !== 'number') continue;
    for (const a of VALUE_AGGS) if (aggs.has(a)) out.push({ how: { agg: a, field: f.name }, label: `${AGG_LONG[a]} ${lowerFirst(f.label)} of`, group: f.label });
  }
  return out;
}

/** The words of one selection: the how before the thing, and the thing. */
export function selWords(vocab: Vocabulary, sel: MeasureSel): { how: string; what: string; choosable: boolean } {
  const t = thingOf(vocab, sel.thing);
  if (!t) return { how: '', what: sel.thing, choosable: false };
  if (t.kind === 'fixed') return { how: t.scale ? 'the' : 'the number of', what: t.label, choosable: false };
  const how = sel.how ?? defaultHow(t)!;
  const choice = howChoices(vocab, t).find((c) => sameHow(c.how, how));
  return { how: choice?.label ?? `${how.agg}${how.field ? ` of ${how.field}` : ''} of`, what: t.label, choosable: true };
}

function selLabel(vocab: Vocabulary, sel: MeasureSel): string {
  const t = thingOf(vocab, sel.thing);
  if (!t) return sel.thing;
  if (t.kind === 'fixed') return t.label;
  const how = sel.how ?? defaultHow(t)!;
  if (t.kind === 'value') return `${AGG_SHORT[how.agg] ?? how.agg} ${t.label}`;
  if (how.agg === 'count') return t.label;
  if (how.agg === 'rate') return `${t.label} per second`;
  const ds = datasetOf(vocab.schema, t.dataset);
  if (how.agg === 'uniq') {
    if (how.field === ds?.default_uniq) return `visitors with ${t.label}`;
    if (how.field === 'user_id') return `signed-in users with ${t.label}`;
    return `different ${fieldLabel(vocab, [t.dataset], how.field ?? '')} values in ${t.label}`;
  }
  return `${AGG_SHORT[how.agg] ?? how.agg} ${fieldLabel(vocab, [t.dataset], how.field ?? '')} of ${t.label}`;
}

const termKey = (vocab: Vocabulary, t: MeasureTerm): string =>
  JSON.stringify([normSel(vocab, t.sel), t.per ? [normSel(vocab, t.per.sel), t.per.scale] : null]);

/** Two terms that ask for the same thing, however they are written. */
export const sameTerm = (vocab: Vocabulary, a: MeasureTerm, b: MeasureTerm): boolean => termKey(vocab, a) === termKey(vocab, b);

export function namedOf(vocab: Vocabulary, term: MeasureTerm): NamedMeasure | undefined {
  const k = termKey(vocab, term);
  return vocab.named.find((n) => termKey(vocab, n.term) === k);
}

/** "sign-ups", "p95 response time", "sign-ups per 100 visitors", "error rate". */
export function autoTermLabel(vocab: Vocabulary, term: MeasureTerm): string {
  const n = namedOf(vocab, term);
  if (n) return n.label;
  const a = selLabel(vocab, term.sel);
  if (!term.per) return a;
  const b = selLabel(vocab, term.per.sel);
  return term.per.scale === 100 ? `${a} per 100 ${b}` : `${a} per ${b.replace(/ies$/, 'y').replace(/(?<!s)s$/, '')}`;
}

export const termLabel = (vocab: Vocabulary, term: MeasureTerm): string => term.label ?? autoTermLabel(vocab, term);

export function termUnit(vocab: Vocabulary, term: MeasureTerm): Unit {
  const t = thingOf(vocab, term.sel.thing);
  if (!t) return '';
  const own = ((): Unit => {
    if (t.scale) return '%';
    if (t.kind === 'fixed') return '';
    const how = term.sel.how ?? defaultHow(t)!;
    if (t.kind === 'value') return t.unit ?? fieldUnit(t.field ?? '');
    if (how.agg === 'rate') return '/s';
    if (how.agg === 'count' || how.agg === 'uniq') return '';
    return fieldUnit(how.field ?? '');
  })();
  if (!term.per) return own;
  if (term.per.scale === 100) return '%';
  return own === 'ms' || own === 'bytes' ? own : '';
}

const termInvert = (vocab: Vocabulary, term: MeasureTerm): boolean => {
  const t = thingOf(vocab, term.sel.thing);
  return !!t?.invert || (!!term.per && term.per.scale === 100 && /error/.test(t?.id ?? ''));
};

// ----------------------------------------------------- sentence → query

function seriesOf(vocab: Vocabulary, sel: MeasureSel): Omit<QuerySeries, 'key'> | null {
  const t = thingOf(vocab, sel.thing);
  if (!t) return null;
  const ds = datasetOf(vocab.schema, t.dataset);
  const base: Omit<QuerySeries, 'key'> = { dataset: t.dataset, agg: 'count' };
  if (t.filter) base.filter = t.filter;
  if (t.kind === 'fixed') {
    base.agg = t.agg ?? 'count';
    if (t.field && !(base.agg === 'uniq' && t.field === ds?.default_uniq)) base.field = t.field;
    return base;
  }
  const how = sel.how ?? defaultHow(t)!;
  base.agg = how.agg;
  if (t.kind === 'value') base.field = t.field;
  else if (how.agg === 'uniq') {
    if (how.field && how.field !== ds?.default_uniq) base.field = how.field;
  } else if (how.agg !== 'count' && how.agg !== 'rate') base.field = how.field;
  return base;
}

const KEYS = 'abcdefgh';

export interface Built {
  series: QuerySeries[];
  formulas: QueryFormula[];
  /** Output column key of each term: a series key or `f0`, `f1`… */
  outKeys: string[];
}

export function buildTerms(vocab: Vocabulary, terms: MeasureTerm[]): Built {
  const series: QuerySeries[] = [];
  const formulas: QueryFormula[] = [];
  const outKeys: string[] = [];
  const plain: number[] = [];
  for (const term of terms) {
    const label = cap(termLabel(vocab, term));
    const num = seriesOf(vocab, term.sel);
    if (!num || series.length >= KEYS.length) continue;
    const k = KEYS[series.length];
    const scaled = !!thingOf(vocab, term.sel.thing)?.scale;
    if (term.per) {
      const den = seriesOf(vocab, term.per.sel);
      if (!den || series.length + 1 >= KEYS.length) continue;
      const k2 = KEYS[series.length + 1];
      series.push({ key: k, ...num, label: cap(selLabel(vocab, term.sel)) }, { key: k2, ...den, label: cap(selLabel(vocab, term.per.sel)) });
      outKeys.push(`f${formulas.length}`);
      formulas.push({ expr: term.per.scale === 100 ? `${k} / ${k2} * 100` : `${k} / ${k2}`, label });
    } else if (scaled) {
      series.push({ key: k, ...num, label });
      outKeys.push(`f${formulas.length}`);
      formulas.push({ expr: `${k} * 100`, label });
    } else {
      plain.push(series.length);
      series.push({ key: k, ...num, label });
      outKeys.push(k);
    }
  }
  // Formulas replace the series in the answer: the plain measures beside them must ask to be shown.
  if (formulas.length) for (const i of plain) series[i] = { ...series[i], show: true };
  return { series, formulas, outKeys };
}

function tidy(q: Query): Query {
  const out = { ...q };
  if (!out.filter) delete out.filter;
  if (!out.group_by?.length) delete out.group_by;
  if (!out.formulas?.length) delete out.formulas;
  if (out.limit === undefined) delete out.limit;
  if (out.order !== 'asc') delete out.order;
  if (out.compare !== 'previous') delete out.compare;
  return out;
}

/**
 * Write an edited sentence back into the query it was read from. When the query holds
 * something the sentence cannot show (`!prev.ok`) only the parts the sentence does show are
 * patched — unless the measure itself was replaced.
 */
export function applySentence(vocab: Vocabulary, q: Query, next: Sentence, prev: Described): Query {
  const out: Query = { ...q, filter: next.filterText.trim(), group_by: next.splitBy, limit: next.limit, order: next.order, compare: next.compare ? 'previous' : undefined };
  if (prev.ok || next.terms !== prev.sentence.terms) {
    const built = buildTerms(vocab, next.terms);
    if (built.series.length) {
      out.series = built.series;
      out.formulas = built.formulas;
    }
  }
  return tidy(out);
}

/** A complete query for a sentence, from nothing. */
export function queryOf(vocab: Vocabulary, s: Sentence, shape: Query['shape'], id = 'q'): Query {
  const built = buildTerms(vocab, s.terms);
  return tidy({ id, shape, series: built.series, formulas: built.formulas, filter: s.filterText.trim(), group_by: s.splitBy, limit: s.limit, order: s.order, compare: s.compare ? 'previous' : undefined });
}

export function makeSentence(p: Partial<Sentence> & { terms: MeasureTerm[] }): Sentence {
  const filters = p.filters ?? (p.filterText ? parseFilter(p.filterText) : []);
  return { terms: p.terms, filters, filterText: p.filterText ?? formatFilter(filters ?? []), splitBy: p.splitBy ?? [], limit: p.limit, order: p.order, compare: !!p.compare };
}

// ----------------------------------------------------- query → sentence

interface Matched {
  sel: MeasureSel;
  extras: Clause[];
}

function matchSeries(vocab: Vocabulary, s: QuerySeries): Matched | null {
  const ds = datasetOf(vocab.schema, s.dataset);
  const clauses = parseFilter(s.filter);
  if (!ds || !clauses) return null;
  const keys = new Set(clauses.map(clauseKey));
  const candidates = vocab.things.filter((t) => t.dataset === s.dataset);
  const nameClause = clauses.find((c) => c.field === 'name' && c.op === 'is' && c.values.length === 1);
  if (nameClause) {
    const dyn = thingOf(vocab, `${s.dataset === 'events' ? 'event' : s.dataset === 'metrics' ? 'metric' : 'none'}:${nameClause.values[0]}`);
    if (dyn && dyn.dataset === s.dataset && !candidates.some((c) => c.id === dyn.id)) candidates.push(dyn);
  }
  let best: { score: number; m: Matched } | null = null;
  for (const t of candidates) {
    const own = parseFilter(t.filter) ?? [];
    const ownKeys = own.map(clauseKey);
    if (!ownKeys.every((k) => keys.has(k))) continue;
    let sel: MeasureSel | null = null;
    const field = s.field || undefined;
    if (t.kind === 'fixed') {
      const want = t.field ?? (t.agg === 'uniq' ? ds.default_uniq ?? undefined : undefined);
      const got = field ?? (s.agg === 'uniq' ? ds.default_uniq ?? undefined : undefined);
      if (s.agg === t.agg && want === got) sel = { thing: t.id };
    } else if (t.kind === 'value') {
      if (field === t.field && VALUE_AGGS.includes(s.agg)) sel = { thing: t.id, how: { agg: s.agg } };
    } else if (s.agg === 'count' || s.agg === 'rate') sel = { thing: t.id, how: { agg: s.agg } };
    else if (s.agg === 'uniq') {
      const f = field ?? ds.default_uniq ?? undefined;
      if (f) sel = { thing: t.id, how: { agg: 'uniq', field: f } };
    } else if (field && VALUE_AGGS.includes(s.agg)) sel = { thing: t.id, how: { agg: s.agg, field } };
    if (!sel) continue;
    const score = own.length * 10 + (t.kind === 'fixed' ? 3 : t.kind === 'value' ? 2 : 1);
    if (!best || score > best.score) best = { score, m: { sel, extras: clauses.filter((c) => !ownKeys.includes(clauseKey(c))) } };
  }
  return best?.m ?? null;
}

export function describe(vocab: Vocabulary, q: Query): Described {
  const reasons: string[] = [];
  const own = (q.filter ?? '').trim();
  const fallback = (): Described => ({
    ok: false,
    reasons,
    sentence: { terms: [], filters: parseFilter(own), filterText: own, splitBy: q.group_by ?? [], limit: q.limit, order: q.order === 'asc' ? 'asc' : undefined, compare: q.compare === 'previous' },
  });

  const byKey = new Map(q.series.map((s) => [s.key, s]));
  if (byKey.size !== q.series.length) reasons.push('two series share a key');
  const used = new Map<string, number>();
  const parsed: { num: string; den?: string; scale: 1 | 100; label?: string }[] = [];
  for (const f of q.formulas ?? []) {
    const e = f.expr.replace(/\s+/g, '');
    const one = /^([A-Za-z]\w*)\*100$/.exec(e);
    const two = /^([A-Za-z]\w*)\/([A-Za-z]\w*)(\*100)?$/.exec(e);
    if (one && byKey.has(one[1])) parsed.push({ num: one[1], scale: 100, label: f.label });
    else if (two && byKey.has(two[1]) && byKey.has(two[2]) && two[1] !== two[2]) parsed.push({ num: two[1], den: two[2], scale: two[3] ? 100 : 1, label: f.label });
    else {
      reasons.push(`the formula “${f.expr}”`);
      continue;
    }
    const p = parsed[parsed.length - 1];
    for (const k of [p.num, p.den]) if (k) used.set(k, (used.get(k) ?? 0) + 1);
  }
  if ([...used.values()].some((n) => n > 1)) reasons.push('a series used by more than one formula');
  if (reasons.length) return fallback();

  const matched = new Map<string, Matched>();
  for (const s of q.series) {
    const m = matchSeries(vocab, s);
    if (!m) {
      reasons.push(parseFilter(s.filter) ? `series ${s.key} (${s.agg} of ${s.dataset})` : `the filter of series ${s.key}, which uses OR or grouping`);
      continue;
    }
    matched.set(s.key, m);
  }
  if (reasons.length) return fallback();

  const hasFormulas = parsed.length > 0;
  const terms: { at: number; term: MeasureTerm }[] = [];
  for (const [i, s] of q.series.entries()) {
    if (used.has(s.key)) {
      if (s.show) reasons.push(`series ${s.key}, shown beside the formula that uses it`);
      continue;
    }
    if (hasFormulas && !s.show) {
      reasons.push(`series ${s.key}, which is hidden`);
      continue;
    }
    const m = matched.get(s.key)!;
    if (thingOf(vocab, m.sel.thing)?.scale) {
      reasons.push(`series ${s.key}, a fraction shown without × 100`);
      continue;
    }
    const term: MeasureTerm = { sel: m.sel };
    if (s.label && s.label.toLowerCase() !== autoTermLabel(vocab, term).toLowerCase()) term.label = s.label;
    terms.push({ at: i, term });
  }
  for (const p of parsed) {
    const num = matched.get(p.num)!;
    const scaled = !!thingOf(vocab, num.sel.thing)?.scale;
    let term: MeasureTerm;
    if (!p.den) {
      if (!scaled) {
        reasons.push('a formula that multiplies by 100');
        continue;
      }
      term = { sel: num.sel };
    } else {
      if (scaled || thingOf(vocab, matched.get(p.den)!.sel.thing)?.scale) {
        reasons.push('a ratio of a percentage');
        continue;
      }
      term = { sel: num.sel, per: { sel: matched.get(p.den)!.sel, scale: p.scale } };
    }
    if (p.label && p.label.toLowerCase() !== autoTermLabel(vocab, term).toLowerCase()) term.label = p.label;
    terms.push({ at: q.series.findIndex((s) => s.key === p.num), term });
  }
  // Filters written on the series (beyond what defines the measure) must be the same everywhere:
  // the sentence has one "where".
  const extraTexts = new Set([...matched.values()].map((m) => m.extras.map(clauseKey).sort().join('\u0002')));
  if (extraTexts.size > 1) reasons.push('series with different filters');
  if (reasons.length || !terms.length) return fallback();

  terms.sort((a, b) => a.at - b.at);
  const extras = [...matched.values()][0]?.extras ?? [];
  const ownClauses = parseFilter(own);
  const filters = ownClauses ? [...extras, ...ownClauses] : null;
  const notes: string[] = [];
  if (q.from !== undefined || q.to !== undefined) notes.push('its own time range');
  return {
    ok: true,
    reasons: notes,
    sentence: {
      terms: terms.map((t) => t.term),
      filters,
      filterText: filters ? formatFilter(filters) : andFilters(formatFilter(extras), own),
      splitBy: q.group_by ?? [],
      limit: q.limit,
      order: q.order === 'asc' ? 'asc' : undefined,
      compare: q.compare === 'previous',
    },
  };
}

// ------------------------------------------------------------ presentation

export type VizId = 'line' | 'area' | 'bars' | 'stacked' | 'number' | 'toplist' | 'table' | 'pie' | 'map';

export interface VizOption {
  id: VizId;
  /** After "as": "a line chart". */
  label: string;
  type: ExploreViz;
  style?: SeriesStyle;
  stacked?: boolean;
  group: 'Over time' | 'Totals';
  keywords?: string[];
}

export const VIZ_OPTIONS: VizOption[] = [
  { id: 'line', label: 'a line chart', type: 'timeseries', style: 'line', stacked: false, group: 'Over time', keywords: ['trend', 'time series', 'over time'] },
  { id: 'area', label: 'an area chart', type: 'timeseries', style: 'area', stacked: false, group: 'Over time' },
  { id: 'bars', label: 'bars over time', type: 'timeseries', style: 'bars', stacked: false, group: 'Over time', keywords: ['histogram', 'columns'] },
  { id: 'stacked', label: 'stacked bars over time', type: 'timeseries', style: 'bars', stacked: true, group: 'Over time', keywords: ['columns'] },
  { id: 'number', label: 'one big number', type: 'value', group: 'Totals', keywords: ['value', 'total', 'kpi', 'single'] },
  { id: 'toplist', label: 'a bar list', type: 'toplist', group: 'Totals', keywords: ['top', 'ranking', 'ranked'] },
  { id: 'table', label: 'a table', type: 'table', group: 'Totals', keywords: ['rows', 'grid'] },
  { id: 'pie', label: 'a donut', type: 'pie', group: 'Totals', keywords: ['pie', 'share'] },
  { id: 'map', label: 'a world map', type: 'geomap', group: 'Totals', keywords: ['countries', 'geo'] },
];

export function vizIdOf(type: ExploreViz, display?: WidgetDisplay): VizId {
  if (type === 'timeseries') return display?.style === 'area' ? 'area' : display?.style === 'bars' ? (display.stacked ? 'stacked' : 'bars') : 'line';
  return type === 'value' ? 'number' : type === 'geomap' ? 'map' : type;
}

/** Chart types that fit the shape of the question, best first. */
export function suggestViz(s: Pick<Sentence, 'splitBy' | 'terms'>): VizId[] {
  if (!s.splitBy.length) return s.terms.length > 1 ? ['line', 'table'] : ['line', 'number'];
  const out: VizId[] = ['line', 'toplist'];
  if (s.splitBy.length === 1 && s.splitBy[0] === 'country') out.push('map');
  if (s.splitBy.length === 1 && s.terms.length === 1) out.push('pie');
  if (s.splitBy.length > 1 || s.terms.length > 1) out.push('table');
  return out;
}

/** Unit, colouring and per-column units for a sentence. */
export function displayOf(vocab: Vocabulary, s: Sentence): Pick<WidgetDisplay, 'unit' | 'invert' | 'columns'> {
  const units = s.terms.map((t) => termUnit(vocab, t));
  const same = units.every((u) => u === units[0]);
  const out: Pick<WidgetDisplay, 'unit' | 'invert' | 'columns'> = { unit: same ? (units[0] ?? '') : '' };
  if (s.terms.length === 1 && termInvert(vocab, s.terms[0])) out.invert = true;
  if (!same) {
    const { outKeys } = buildTerms(vocab, s.terms);
    out.columns = Object.fromEntries(outKeys.map((k, i) => [k, { unit: units[i] }]));
  }
  return out;
}

/** "Sign-ups by country where device is mobile". */
export function titleOf(vocab: Vocabulary, d: Described, q: Query): string {
  const datasets = queryDatasets(q);
  const s = d.sentence;
  const what = d.ok
    ? s.terms.map((t) => termLabel(vocab, t)).join(' and ')
    : (q.formulas?.length ? q.formulas.map((f) => f.label || f.expr) : q.series.map((x) => x.label || `${x.agg} of ${x.dataset}`)).join(', ');
  const by = s.splitBy.length ? ` by ${s.splitBy.map((f) => fieldLabel(vocab, datasets, f)).join(' and ')}` : '';
  const where = s.filters?.length
    ? ` where ${s.filters.slice(0, 2).map((c) => clauseText(vocab, datasets, c)).join(' and ')}${s.filters.length > 2 ? ' and more' : ''}`
    : !s.filters && s.filterText
      ? ' (filtered)'
      : '';
  return cap(`${what}${by}${where}`);
}

const RANGE_WORDS: Record<string, [string, string]> = { s: ['second', 'seconds'], m: ['minute', 'minutes'], h: ['hour', 'hours'], d: ['day', 'days'], w: ['week', 'weeks'] };
/** `7d` → "the last 7 days". */
export function rangeWords(range: string | null): string {
  if (!range) return 'a fixed time range';
  const m = /^(\d+)([smhdw])$/.exec(range);
  if (!m) return range;
  const n = Number(m[1]);
  return n === 1 ? `the last ${RANGE_WORDS[m[2]][0]}` : `the last ${n} ${RANGE_WORDS[m[2]][1]}`;
}

/** The whole sentence as plain text — what the command palette shows before running. */
export function sentenceText(vocab: Vocabulary, s: Sentence, viz: VizId, range: string | null | undefined): string {
  const datasets = [...new Set(s.terms.flatMap((t) => [thingOf(vocab, t.sel.thing)?.dataset, t.per ? thingOf(vocab, t.per.sel.thing)?.dataset : undefined]).filter((x): x is string => !!x))];
  const terms = s.terms.map((t) => {
    const a = selWords(vocab, t.sel);
    const lead = `${a.how} ${a.what}`.trim();
    if (!t.per) return lead;
    const b = selWords(vocab, t.per.sel);
    return `${lead} per ${t.per.scale === 100 ? '100 ' : ''}${b.how === 'the number of' || b.how === 'the' ? '' : `${b.how} `}${b.what}`;
  });
  let out = `Show ${terms.join(' and ')}`;
  if (s.filters?.length) out += ` where ${s.filters.map((c) => clauseText(vocab, datasets, c)).join(' and ')}`;
  else if (!s.filters && s.filterText) out += ` where ${s.filterText}`;
  if (s.splitBy.length) out += ` split by ${s.splitBy.map((f) => fieldLabel(vocab, datasets, f)).join(' and ')}`;
  if (range !== undefined) out += ` over ${rangeWords(range)}`;
  out += ` as ${VIZ_OPTIONS.find((v) => v.id === viz)?.label ?? viz}`;
  if (s.compare) out += ', compared with the previous period';
  return out;
}

// ------------------------------------------------------ how it is calculated

const AGG_EXPLAIN: Record<string, (f: string) => string> = {
  count: () => 'Counts rows',
  rate: () => 'Counts rows and divides by the seconds in each bucket',
  uniq: (f) => `Counts different values of ${f}`,
  sum: (f) => `Adds up ${f}`,
  avg: (f) => `Averages ${f}`,
  min: (f) => `Takes the lowest ${f}`,
  max: (f) => `Takes the highest ${f}`,
};

export interface Explained {
  series: { key: string; text: string; filter: string }[];
  formulas: string[];
  filter: string;
  groupBy: string[];
}

export function explain(vocab: Vocabulary, q: Query): Explained {
  return {
    series: q.series.map((s) => {
      const ds = datasetOf(vocab.schema, s.dataset);
      const field = s.field || (s.agg === 'uniq' ? ds?.default_uniq ?? '' : '');
      const pct = /^p(\d\d)$/.exec(s.agg);
      const how = pct ? `Takes the ${pct[1]}th percentile of ${field}` : (AGG_EXPLAIN[s.agg]?.(field) ?? `${s.agg} of ${field}`);
      return { key: s.key, text: `${how} in ${ds?.label ?? s.dataset}`, filter: s.filter ?? '' };
    }),
    formulas: (q.formulas ?? []).map((f) => f.expr),
    filter: q.filter ?? '',
    groupBy: q.group_by ?? [],
  };
}

/** `meta.source` in plain words. */
export function sourceWords(source: string | undefined): string {
  if (!source) return '';
  if (source === 'raw') return 'Answered by reading the individual rows.';
  if (source === 'cache') return 'Answered from a stored answer to the same question.';
  if (source === 'cache+tail') return 'Answered from a stored answer, plus a fresh read of the newest data.';
  if (source.startsWith('rollup:')) {
    const raw = source.endsWith('+raw');
    return `Answered from summaries kept up to date as data arrives${raw ? ', with the edges of the time range read from individual rows' : ''}.`;
  }
  return `Answered from: ${source}.`;
}

/** Aggregations whose groups add up to the total — a share of the whole means something. */
export function isAdditive(q: Pick<Query, 'series' | 'formulas'>): boolean {
  return !q.formulas?.length && q.series.length >= 1 && ['count', 'sum', 'uniq', 'rate'].includes(q.series[0].agg);
}
