// The examples gallery as data: one typed array, easy to extend.
//
// Every example is a sentence (measure, filter, split, chart type), so opening one fills in the
// sentence builder. Examples use only the tracker's standard events, the standard datasets, and
// names this installation reports: `{x}` in an example is bound at run time to one of the event
// or metric names the server has seen (see BINDERS) — nothing here knows a particular product.
import type { FunnelSpec, Query, RetentionRequest, WidgetDisplay } from '../api/types';
import type { Catalog } from './catalog';
import { formatFilter, parseFilter } from './filterLang';
import {
  cap, describe, displayOf, eventLabel, makeSentence, queryOf, STANDARD_EVENTS, thingOf, titleOf, VIZ_OPTIONS,
  type How, type MeasureTerm, type Sentence, type VizId, type VizOption, type Vocabulary,
} from './measures';
import { widgetDef, type ExploreViz } from './widgets';

export const EXAMPLE_GROUPS = ['Audience', 'Acquisition', 'Content', 'Conversion', 'Retention', 'Reliability', 'Performance', 'Servers', 'Product × performance'] as const;
export type ExampleGroup = (typeof EXAMPLE_GROUPS)[number];

export const GROUP_BLURB: Record<ExampleGroup, string> = {
  Audience: 'Who visits, from where, on what',
  Acquisition: 'Where visitors come from and which traffic sources are worth it',
  Content: 'What people read and how far they get',
  Conversion: 'How many visitors do the thing you care about',
  Retention: 'Whether people come back',
  Reliability: 'Errors, failing routes, logs and uptime',
  Performance: 'How fast your services and pages answer',
  Servers: 'CPU, memory, disk and any metric by host',
  'Product × performance': 'Product and service data side by side',
};

/** What `{x}` stands for: a name picked from what the server has seen. */
export type Bind = 'goal' | 'cpu' | 'memory' | 'disk' | 'load' | 'network' | 'metric';

/** What must exist for an example to have an answer. */
export type Need = 'events' | 'sessions' | 'requests' | 'logs' | 'metrics' | 'checks' | `event:${string}`;

export interface ExampleDef {
  id: string;
  group: ExampleGroup;
  /** The question in plain words; `{x}` is replaced by the bound name. */
  question: string;
  /** Measures; a thing id of `{x}` is the bound event or metric. */
  terms?: MeasureTerm[];
  /** Filter-language text. */
  filter?: string;
  splitBy?: string[];
  viz?: VizId;
  compare?: boolean;
  limit?: number;
  needs: Need[];
  bind?: Bind;
  /** An analysis page instead of a query: opens Funnels or Retention. */
  funnel?: (x: string) => FunnelSpec;
  retention?: Omit<RetentionRequest, 'from' | 'to'>;
}

const m = (thing: string, agg?: string, field?: string): MeasureTerm => ({ sel: agg ? { thing, how: { agg, ...(field ? { field } : {}) } as How } : { thing } });
const per = (a: MeasureTerm, b: MeasureTerm, scale: 1 | 100 = 100): MeasureTerm => ({ sel: a.sel, per: { sel: b.sel, scale } });
const X = '{x}';

export const EXAMPLES: ExampleDef[] = [
  // ---- Audience
  { id: 'visitors-total', group: 'Audience', question: 'How many people visited, and is that up or down?', terms: [m('visitors')], viz: 'number', compare: true, needs: ['events'] },
  { id: 'visitors-trend', group: 'Audience', question: 'How do visitors and pageviews move over time?', terms: [m('visitors'), m('pageviews')], viz: 'line', needs: ['events'] },
  { id: 'visitors-country', group: 'Audience', question: 'Which countries do visitors come from?', terms: [m('visitors')], splitBy: ['country'], viz: 'map', needs: ['events'] },
  { id: 'visitors-city', group: 'Audience', question: 'Which cities send the most visitors?', terms: [m('visitors')], splitBy: ['city'], viz: 'toplist', needs: ['events'] },
  { id: 'visitors-device', group: 'Audience', question: 'Do people use phones, tablets or desktops?', terms: [m('visitors')], splitBy: ['device'], viz: 'pie', needs: ['events'] },
  { id: 'device-trend', group: 'Audience', question: 'Is mobile traffic growing?', terms: [m('visitors')], splitBy: ['device'], viz: 'area', needs: ['events'] },
  { id: 'visitors-browser', group: 'Audience', question: 'Which browsers should we test in?', terms: [m('visitors')], splitBy: ['browser'], viz: 'toplist', needs: ['events'] },
  { id: 'visitors-os', group: 'Audience', question: 'Which operating systems do visitors use?', terms: [m('visitors')], splitBy: ['os'], viz: 'toplist', needs: ['events'] },
  { id: 'visitors-lang', group: 'Audience', question: 'Which languages do visitors read?', terms: [m('visitors')], splitBy: ['lang'], viz: 'toplist', needs: ['events'] },
  { id: 'browser-os', group: 'Audience', question: 'Which browser and operating system pairs are most common?', terms: [m('visitors')], splitBy: ['browser', 'os'], viz: 'table', needs: ['events'] },

  // ---- Acquisition
  { id: 'sources', group: 'Acquisition', question: 'Which traffic sources send visitors?', terms: [m('visitors')], splitBy: ['source'], viz: 'toplist', needs: ['events'] },
  { id: 'channels', group: 'Acquisition', question: 'How do visits split between search, social, direct and the rest?', terms: [m('sessions')], splitBy: ['channel'], viz: 'pie', needs: ['sessions'] },
  { id: 'sources-trend', group: 'Acquisition', question: 'Which traffic sources are growing?', terms: [m('visitors')], splitBy: ['source'], viz: 'line', limit: 5, needs: ['events'] },
  { id: 'referrers', group: 'Acquisition', question: 'Which websites link to us?', terms: [m('visitors')], filter: 'referrer_host:*', splitBy: ['referrer_host'], viz: 'toplist', needs: ['events'] },
  { id: 'campaigns', group: 'Acquisition', question: 'Which campaigns bring visitors?', terms: [m('visitors')], filter: 'utm_campaign:*', splitBy: ['utm_campaign'], viz: 'toplist', needs: ['events'] },
  { id: 'bounce-source', group: 'Acquisition', question: 'Which traffic sources send people who leave at once?', terms: [m('bounce_rate')], splitBy: ['source'], viz: 'toplist', needs: ['sessions'] },
  { id: 'duration-channel', group: 'Acquisition', question: 'Which channels bring the longest visits?', terms: [m('visit_duration', 'avg')], splitBy: ['channel'], viz: 'toplist', needs: ['sessions'] },
  { id: 'entry-by-source', group: 'Acquisition', question: 'Where does each traffic source land people?', terms: [m('sessions')], splitBy: ['source', 'entry_path'], viz: 'table', limit: 20, needs: ['sessions'] },

  // ---- Content
  { id: 'top-pages', group: 'Content', question: 'Which pages are viewed most?', terms: [m('pageviews')], splitBy: ['path'], viz: 'toplist', needs: ['events'] },
  { id: 'pageviews-compare', group: 'Content', question: 'Pageviews now against the period before', terms: [m('pageviews')], viz: 'line', compare: true, needs: ['events'] },
  { id: 'entry-pages', group: 'Content', question: 'On which pages do visits start?', terms: [m('sessions')], splitBy: ['entry_path'], viz: 'toplist', needs: ['sessions'] },
  { id: 'exit-pages', group: 'Content', question: 'On which pages do visits end?', terms: [m('sessions')], splitBy: ['exit_path'], viz: 'toplist', needs: ['sessions'] },
  { id: 'bounce-entry', group: 'Content', question: 'Which landing pages lose people straight away?', terms: [m('bounce_rate')], splitBy: ['entry_path'], viz: 'toplist', needs: ['sessions'] },
  { id: 'time-per-page', group: 'Content', question: 'Which pages hold attention longest?', terms: [m('engaged_time', 'sum')], splitBy: ['path'], viz: 'toplist', needs: ['event:engage'] },
  { id: 'scroll-per-page', group: 'Content', question: 'How far down each page do people scroll?', terms: [m('scroll_depth', 'avg')], splitBy: ['path'], viz: 'toplist', needs: ['event:engage'] },
  { id: 'pages-per-visit', group: 'Content', question: 'How many pages does a visit see?', terms: [m('pages_per_visit', 'avg')], viz: 'number', compare: true, needs: ['sessions'] },
  { id: 'outbound', group: 'Content', question: 'Which outbound links get clicked?', terms: [m('event:outbound')], splitBy: ['props.url'], viz: 'toplist', needs: ['event:outbound'] },
  { id: 'downloads', group: 'Content', question: 'Which files are downloaded?', terms: [m('event:download')], splitBy: ['props.url'], viz: 'toplist', needs: ['event:download'] },

  // ---- Conversion
  { id: 'goal-total', group: 'Conversion', question: 'How many {x} did we get?', terms: [m(X)], viz: 'number', compare: true, needs: ['events'], bind: 'goal' },
  { id: 'goal-trend', group: 'Conversion', question: 'Are {x} going up?', terms: [m(X)], viz: 'bars', needs: ['events'], bind: 'goal' },
  { id: 'goal-rate', group: 'Conversion', question: 'What share of visitors end in {x}?', terms: [per(m(X), m('visitors'))], viz: 'number', compare: true, needs: ['events'], bind: 'goal' },
  { id: 'goal-rate-source', group: 'Conversion', question: 'Which traffic sources convert best into {x}?', terms: [per(m(X), m('visitors'))], splitBy: ['source'], viz: 'toplist', needs: ['events'], bind: 'goal' },
  { id: 'goal-rate-trend', group: 'Conversion', question: 'Is the conversion into {x} improving?', terms: [per(m(X), m('visitors'))], viz: 'line', needs: ['events'], bind: 'goal' },
  { id: 'goal-country', group: 'Conversion', question: 'Which countries do {x} come from?', terms: [m(X)], splitBy: ['country'], viz: 'toplist', needs: ['events'], bind: 'goal' },
  { id: 'goal-device', group: 'Conversion', question: 'Do {x} happen on phones or desktops?', terms: [m(X)], splitBy: ['device'], viz: 'pie', needs: ['events'], bind: 'goal' },
  { id: 'goal-people', group: 'Conversion', question: 'How many different people are behind {x}?', terms: [m(X, 'uniq', 'visitor_id')], viz: 'number', needs: ['events'], bind: 'goal' },
  { id: 'custom-events', group: 'Conversion', question: 'Which of our own events happen most?', terms: [m('custom_events')], splitBy: ['name'], viz: 'toplist', needs: ['events'], bind: 'goal' },
  {
    id: 'goal-funnel', group: 'Conversion', question: 'How many visitors go from a page view to {x}?', needs: ['events'], bind: 'goal',
    funnel: (x) => ({ steps: [{ label: 'Viewed a page', filter: 'name:pageview' }, { label: cap(eventLabel(x)), filter: formatFilter([{ field: 'name', op: 'is', values: [x] }]) }], window_ms: 86_400_000, actor: 'visitor', filter: '', group_by: null }),
  },

  // ---- Retention
  { id: 'signed-in-trend', group: 'Retention', question: 'How many signed-in users are active?', terms: [m('signed_in_users')], viz: 'line', needs: ['events'] },
  { id: 'visits-per-visitor', group: 'Retention', question: 'How often does a visitor come back in a day?', terms: [per(m('sessions'), m('visitors'), 1)], viz: 'number', needs: ['sessions'] },
  { id: 'bounce-trend', group: 'Retention', question: 'Is the bounce rate getting better?', terms: [m('bounce_rate')], viz: 'line', compare: true, needs: ['sessions'] },
  { id: 'time-per-visitor', group: 'Retention', question: 'How much time does a visitor spend with us?', terms: [per(m('engaged_time', 'sum'), m('visitors'), 1)], viz: 'number', compare: true, needs: ['event:engage'] },
  { id: 'actions-per-user', group: 'Retention', question: 'How many actions does a signed-in user take?', terms: [per(m('custom_events'), m('signed_in_users'), 1)], viz: 'line', needs: ['events'], bind: 'goal' },
  { id: 'retention-week', group: 'Retention', question: 'Do signed-in users come back week after week?', needs: ['events'], retention: { start_filter: 'name:pageview', return_filter: '', unit: 'week', periods: 6, actor: 'user', filter: '' } },
  { id: 'retention-day', group: 'Retention', question: 'Do signed-in users come back the next day?', needs: ['events'], retention: { start_filter: 'name:pageview', return_filter: '', unit: 'day', periods: 8, actor: 'user', filter: '' } },

  // ---- Reliability
  { id: 'error-rate', group: 'Reliability', question: 'What share of requests fail?', terms: [per(m('server_errors'), m('requests'))], viz: 'number', compare: true, needs: ['requests'] },
  { id: 'error-rate-service', group: 'Reliability', question: 'Which service is failing?', terms: [per(m('server_errors'), m('requests'))], splitBy: ['service'], viz: 'line', needs: ['requests'] },
  { id: 'errors-route', group: 'Reliability', question: 'Which routes return the most server errors?', terms: [m('server_errors')], splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'status-classes', group: 'Reliability', question: 'How do answers split between 2xx, 4xx and 5xx?', terms: [m('requests')], splitBy: ['status_class'], viz: 'stacked', needs: ['requests'] },
  { id: 'vendor-errors', group: 'Reliability', question: 'Which outside services fail us?', terms: [per(m('server_errors'), m('requests'))], filter: 'kind:vendor', splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'error-logs', group: 'Reliability', question: 'Are error log lines piling up?', terms: [m('error_logs')], viz: 'bars', compare: true, needs: ['logs'] },
  { id: 'logs-level', group: 'Reliability', question: 'How loud are the logs, by level?', terms: [m('log_lines')], splitBy: ['level'], viz: 'stacked', needs: ['logs'] },
  { id: 'error-logs-service', group: 'Reliability', question: 'Which service logs the most errors?', terms: [m('error_logs')], splitBy: ['service'], viz: 'toplist', needs: ['logs'] },
  { id: 'uptime', group: 'Reliability', question: 'How much of the time were we up?', terms: [m('uptime')], splitBy: ['monitor'], viz: 'toplist', needs: ['checks'] },
  { id: 'failed-checks', group: 'Reliability', question: 'When did uptime checks fail?', terms: [m('failed_checks')], splitBy: ['monitor'], viz: 'bars', needs: ['checks'] },

  // ---- Performance
  { id: 'p95', group: 'Performance', question: 'How slow is a slow request?', terms: [m('response_time', 'p95')], viz: 'number', compare: true, needs: ['requests'] },
  { id: 'latency-bands', group: 'Performance', question: 'Median, p95 and p99 response time over time', terms: [m('response_time', 'p50'), m('response_time', 'p95'), m('response_time', 'p99')], viz: 'line', needs: ['requests'] },
  { id: 'slow-routes', group: 'Performance', question: 'Which routes are slowest?', terms: [m('response_time', 'p95')], splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'rps-service', group: 'Performance', question: 'How many requests per second does each service take?', terms: [m('requests', 'rate')], splitBy: ['service'], viz: 'line', needs: ['requests'] },
  { id: 'slow-requests', group: 'Performance', question: 'Which routes take longer than a second?', terms: [m('requests')], filter: 'duration_ms:>1000', splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'vendor-latency', group: 'Performance', question: 'How slow are the outside services we call?', terms: [m('response_time', 'p95')], filter: 'kind:vendor', splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'latency-host', group: 'Performance', question: 'Is one host slower than the others?', terms: [m('response_time', 'p95')], splitBy: ['host'], viz: 'line', needs: ['requests'] },
  { id: 'response-size', group: 'Performance', question: 'Which routes send the biggest responses?', terms: [m('response_size', 'avg')], splitBy: ['route'], viz: 'toplist', needs: ['requests'] },
  { id: 'check-latency', group: 'Performance', question: 'How fast do uptime checks answer?', terms: [m('check_latency', 'avg')], splitBy: ['monitor'], viz: 'line', needs: ['checks'] },
  { id: 'lcp', group: 'Performance', question: 'How long until visitors see the main content?', terms: [m('lcp', 'p75')], viz: 'number', compare: true, needs: ['event:web_vital'] },

  // ---- Servers
  { id: 'cpu-host', group: 'Servers', question: 'How busy is each host? ({x})', terms: [m(X, 'avg')], splitBy: ['host'], viz: 'line', needs: ['metrics'], bind: 'cpu' },
  { id: 'memory-host', group: 'Servers', question: 'Which host is short of memory? ({x})', terms: [m(X, 'avg')], splitBy: ['host'], viz: 'line', needs: ['metrics'], bind: 'memory' },
  { id: 'disk-host', group: 'Servers', question: 'Which disk fills up first? ({x})', terms: [m(X, 'max')], splitBy: ['host'], viz: 'toplist', needs: ['metrics'], bind: 'disk' },
  { id: 'load-host', group: 'Servers', question: 'How does load move through the day? ({x})', terms: [m(X, 'avg')], splitBy: ['host'], viz: 'line', needs: ['metrics'], bind: 'load' },
  { id: 'network-host', group: 'Servers', question: 'Which host moves the most traffic? ({x})', terms: [m(X, 'avg')], splitBy: ['host'], viz: 'area', needs: ['metrics'], bind: 'network' },
  { id: 'cpu-peak', group: 'Servers', question: 'What was the highest reading, per host? ({x})', terms: [m(X, 'max')], splitBy: ['host'], viz: 'toplist', needs: ['metrics'], bind: 'cpu' },
  { id: 'hosts', group: 'Servers', question: 'How many hosts are reporting?', terms: [m('hosts')], viz: 'number', needs: ['metrics'] },
  { id: 'any-metric', group: 'Servers', question: 'Any metric you send, over time ({x})', terms: [m(X, 'avg')], viz: 'line', compare: true, needs: ['metrics'], bind: 'metric' },
  { id: 'metric-names', group: 'Servers', question: 'Which metrics arrive, and how many samples?', terms: [m('rows:metrics')], splitBy: ['name'], viz: 'table', limit: 20, needs: ['metrics'] },

  // ---- Product × performance
  { id: 'pageviews-latency', group: 'Product × performance', question: 'Does the website slow down when traffic rises?', terms: [m('pageviews'), m('response_time', 'p95')], viz: 'line', needs: ['events', 'requests'] },
  { id: 'goal-errors', group: 'Product × performance', question: 'Do {x} drop when the error rate climbs?', terms: [m(X), per(m('server_errors'), m('requests'))], viz: 'line', needs: ['events', 'requests'], bind: 'goal' },
  { id: 'visitors-rps', group: 'Product × performance', question: 'How many requests does one visitor cause?', terms: [per(m('requests'), m('visitors'), 1)], viz: 'line', needs: ['events', 'requests'] },
  { id: 'js-errors-page-browser', group: 'Product × performance', question: 'On which pages and browsers does our JavaScript break?', terms: [m('event:js_error')], splitBy: ['path', 'browser'], viz: 'table', limit: 20, needs: ['event:js_error'] },
  { id: 'js-errors-messages', group: 'Product × performance', question: 'Which JavaScript errors do visitors hit most?', terms: [m('event:js_error')], splitBy: ['props.message'], viz: 'toplist', needs: ['event:js_error'] },
  { id: 'js-vs-server-errors', group: 'Product × performance', question: 'Do browser errors follow server errors?', terms: [m('event:js_error'), m('server_errors')], viz: 'line', needs: ['event:js_error', 'requests'] },
  { id: 'js-errors-per-visitor', group: 'Product × performance', question: 'What share of visitors hit a JavaScript error?', terms: [per(m('event:js_error', 'uniq', 'visitor_id'), m('visitors'))], viz: 'number', compare: true, needs: ['event:js_error'] },
  { id: 'vitals-page-device', group: 'Product × performance', question: 'Which pages load slowly, and on which devices?', terms: [m('lcp', 'p75')], splitBy: ['path', 'device'], viz: 'table', limit: 20, needs: ['event:web_vital'] },
  { id: 'lcp-browser', group: 'Product × performance', question: 'Is the website slower in some browsers?', terms: [m('lcp', 'p75')], splitBy: ['browser'], viz: 'toplist', needs: ['event:web_vital'] },
  { id: 'inp-device', group: 'Product × performance', question: 'Does the page react slowly on phones?', terms: [m('inp', 'p75')], splitBy: ['device'], viz: 'toplist', needs: ['event:web_vital'] },
  { id: 'lcp-country', group: 'Product × performance', question: 'Where in the world is the website slow?', terms: [m('lcp', 'p75')], splitBy: ['country'], viz: 'map', needs: ['event:web_vital'] },
  { id: 'outbound-source', group: 'Product × performance', question: 'Which traffic sources send people who click away to other websites?', terms: [m('event:outbound')], splitBy: ['source'], viz: 'toplist', needs: ['event:outbound'] },
  { id: 'lcp-vs-backend', group: 'Product × performance', question: 'Is slow loading the browser or the backend?', terms: [m('lcp', 'p75'), m('response_time', 'p95')], viz: 'line', needs: ['event:web_vital', 'requests'] },
];

// ------------------------------------------------------------------ binding

/** Names that look like a goal, most telling first. */
const GOALS = [/sign.?up|regist/i, /purchase|order|checkout|subscri|paid/i, /upgrade|trial|convert|lead/i];

/** The event that looks most like a goal (a sign-up, a purchase…), else the most frequent own event. */
export function goalEvent(c: Pick<Catalog, 'events'>): string | undefined {
  const own = c.events.filter((e) => !STANDARD_EVENTS.includes(e));
  for (const re of GOALS) {
    const hit = own.find((e) => re.test(e));
    if (hit) return hit;
  }
  return own[0];
}

const BINDERS: Record<Bind, (c: Catalog) => string | undefined> = {
  goal: goalEvent,
  cpu: (c) => c.metrics.find((n) => /cpu/i.test(n) && !/^featherstat\./.test(n)),
  memory: (c) => c.metrics.find((n) => /mem/i.test(n) && !/^featherstat\./.test(n)),
  disk: (c) => c.metrics.find((n) => /disk|fs\./i.test(n) && !/^featherstat\./.test(n)),
  load: (c) => c.metrics.find((n) => /load/i.test(n) && !/^featherstat\./.test(n)),
  network: (c) => c.metrics.find((n) => /net.*(rx|recv|in)|(rx|recv)_bytes/i.test(n)) ?? c.metrics.find((n) => /net/i.test(n) && !/^featherstat\./.test(n)),
  metric: (c) => c.metrics.find((n) => !/^(system|featherstat)\./.test(n)) ?? c.metrics[0],
};

/** What to send so that an example has data, and where Help explains it. */
const SEND: Record<string, { text: string; help: string }> = {
  events: { text: 'Add the tracking script to your website.', help: 'start' },
  sessions: { text: 'Add the tracking script to your website.', help: 'start' },
  standard: { text: 'The tracking script records this by itself once people use your website in a browser.', help: 'start' },
  goal: { text: "Track an event of your own, for example featherstat.track('signup').", help: 'events' },
  requests: { text: 'Send requests from your backend, or point an OpenTelemetry exporter at this server.', help: 'backend' },
  logs: { text: 'Send log lines from your backend, or run the agent with --log.', help: 'backend' },
  metrics: { text: 'Run “featherstat agent” on a host to send CPU, memory, disk and network readings.', help: 'servers' },
  metric: { text: 'Send a metric of your own to /api/ingest/metrics.', help: 'backend' },
  checks: { text: 'Add an uptime monitor on the Uptime page.', help: 'servers' },
};

export interface Example {
  def: ExampleDef;
  id: string;
  group: ExampleGroup;
  question: string;
  /** Present when the data this needs is not on this installation. */
  missing?: { text: string; help: string };
  kind: 'query' | 'funnel' | 'retention';
  // kind 'query'
  sentence?: Sentence;
  query?: Query;
  viz?: VizOption;
  display?: WidgetDisplay;
  title?: string;
  // analysis kinds
  funnel?: FunnelSpec;
  retention?: Omit<RetentionRequest, 'from' | 'to'>;
  /** Where "Open" goes (without the time range). */
  href: string;
}

function bindTerms(terms: MeasureTerm[], thing: string): MeasureTerm[] {
  const sub = (id: string) => (id === X ? thing : id);
  return terms.map((t) => ({ sel: { ...t.sel, thing: sub(t.sel.thing) }, ...(t.per ? { per: { sel: { ...t.per.sel, thing: sub(t.per.sel.thing) }, scale: t.per.scale } } : {}) }));
}

function build(vocab: Vocabulary, def: ExampleDef, bound: string | undefined): Pick<Example, 'sentence' | 'query' | 'viz' | 'display' | 'title'> | null {
  if (!def.terms) return null;
  const thing = def.bind === 'goal' ? `event:${bound ?? ''}` : `metric:${bound ?? ''}`;
  const terms = bindTerms(def.terms, thing);
  if (terms.some((t) => !thingOf(vocab, t.sel.thing) || (t.per && !thingOf(vocab, t.per.sel.thing)))) return null;
  const viz = VIZ_OPTIONS.find((v) => v.id === (def.viz ?? 'line')) ?? VIZ_OPTIONS[0];
  const shape = widgetDef(viz.type).shape!;
  const tableLike = shape === 'table';
  const sentence = makeSentence({ terms, filterText: def.filter ?? '', splitBy: def.splitBy ?? [], compare: !!def.compare && viz.type !== 'pie' && viz.type !== 'geomap', limit: def.limit ?? (viz.type === 'geomap' ? 300 : tableLike ? (viz.type === 'pie' ? 6 : 10) : undefined) });
  const query = queryOf(vocab, sentence, shape, 'explore');
  const display: WidgetDisplay = { ...(viz.type === 'timeseries' ? { style: viz.style ?? 'line', stacked: !!viz.stacked } : {}), ...displayOf(vocab, sentence) };
  return { sentence, query, viz, display, title: titleOf(vocab, describe(vocab, query), query) };
}

const enc = (v: unknown) => encodeURIComponent(JSON.stringify(v));

/** The examples for this installation: names bound, queries built, missing data named. */
export function resolveExamples(vocab: Vocabulary, catalog: Catalog): Example[] {
  const rows = catalog.rows;
  const hasRows = (ds: string) => !rows || (rows[ds] ?? 0) > 0;
  return EXAMPLES.map((def): Example => {
    const bound = def.bind ? BINDERS[def.bind](catalog) : undefined;
    const label = bound === undefined ? (def.bind === 'goal' ? 'sign-ups' : 'a metric') : def.bind === 'goal' ? eventLabel(bound) : bound;
    const question = def.question.replace('{x}', label);
    let missing: Example['missing'];
    for (const need of def.needs) {
      if (need.startsWith('event:')) {
        if (!catalog.events.includes(need.slice(6))) missing = hasRows('events') ? SEND.standard : SEND.events;
      } else if (!hasRows(need)) missing = SEND[need];
      if (missing) break;
    }
    if (!missing && def.bind && bound === undefined) missing = def.bind === 'goal' ? SEND.goal : def.bind === 'metric' ? SEND.metric : SEND.metrics;
    const base = { def, id: def.id, group: def.group, question, missing };
    /** A measure defined by an event name ("visitors" needs page views) has data only once that event was seen. */
    const eventsSeen = (q: Query): boolean =>
      q.series.every((s) => s.dataset !== 'events' || (parseFilter(s.filter) ?? []).every((c) => !(c.field === 'name' && c.op === 'is') || c.values.some((v) => catalog.events.includes(v))));
    if (def.funnel) {
      const funnel = def.funnel(bound ?? 'signup');
      return { ...base, kind: 'funnel', funnel, href: `/funnels?q=${enc(funnel)}` };
    }
    if (def.retention) return { ...base, kind: 'retention', retention: def.retention, href: `/retention?q=${enc(def.retention)}` };
    const built = build(vocab, def, bound ?? (def.bind === 'goal' ? 'signup' : def.bind ? 'system.cpu.user' : undefined));
    if (!built) return { ...base, kind: 'query', missing: missing ?? SEND.events, href: '/explore' };
    if (!base.missing && built.query && catalog.loaded && rows && !eventsSeen(built.query)) base.missing = def.bind === 'goal' && !catalog.events.includes(bound ?? '') ? SEND.goal : hasRows('events') ? SEND.standard : SEND.events;
    return { ...base, kind: 'query', ...built, href: `/explore?q=${enc({ query: built.query, viz: built.viz!.type as ExploreViz, display: built.display })}` };
  });
}

/**
 * Development self-check: every example must build a query the schema accepts and the sentence
 * builder reads back unchanged. Returns the problems found (and logs them).
 */
export function checkExamples(vocab: Vocabulary): string[] {
  const problems: string[] = [];
  const ids = new Set<string>();
  const ds = (name: string) => vocab.schema.datasets.find((d) => d.name === name);
  const fieldOk = (dataset: string, f: string) => {
    const d = ds(dataset);
    return !!d && (d.fields.some((x) => x.name === f) || (!!d.json_field && f.startsWith(`${d.json_field}.`)));
  };
  for (const def of EXAMPLES) {
    const bad = (why: string) => problems.push(`${def.id}: ${why}`);
    if (ids.has(def.id)) bad('duplicate id');
    ids.add(def.id);
    if (!EXAMPLE_GROUPS.includes(def.group)) bad(`unknown group ${def.group}`);
    if (def.question.includes('{x}') && !def.bind) bad('{x} without a bind');
    if (def.funnel || def.retention) {
      const filters = def.funnel ? def.funnel('signup').steps.map((s) => s.filter) : [def.retention!.start_filter, def.retention!.return_filter];
      for (const f of filters) for (const c of parseFilter(f) ?? []) if (c.field && !fieldOk('events', c.field)) bad(`unknown field ${c.field}`);
      continue;
    }
    const built = build(vocab, def, def.bind === 'goal' ? 'signup' : 'system.cpu.user');
    if (!built?.query || !built.sentence) {
      bad('a measure is not in the vocabulary');
      continue;
    }
    const q = built.query;
    if (q.series.length < 1 || q.series.length > 8) bad(`${q.series.length} series`);
    for (const s of q.series) {
      if (!ds(s.dataset)) bad(`unknown dataset ${s.dataset}`);
      if (!vocab.schema.aggs.includes(s.agg)) bad(`unknown aggregation ${s.agg}`);
      if (s.field && !fieldOk(s.dataset, s.field)) bad(`unknown field ${s.dataset}.${s.field}`);
      if (!['count', 'rate', 'uniq'].includes(s.agg) && !s.field) bad(`${s.agg} without a field`);
      const own = parseFilter(s.filter);
      if (!own) bad(`unreadable series filter ${s.filter}`);
      for (const c of own ?? []) if (c.field && !fieldOk(s.dataset, c.field)) bad(`unknown field ${s.dataset}.${c.field}`);
      for (const g of q.group_by ?? []) if (!fieldOk(s.dataset, g)) bad(`cannot split ${s.dataset} by ${g}`);
      const shared = parseFilter(q.filter);
      if (!shared) bad(`unreadable filter ${q.filter}`);
      for (const c of shared ?? []) if (c.field && !fieldOk(s.dataset, c.field)) bad(`filter field ${c.field} is not in ${s.dataset}`);
    }
    if ((q.group_by?.length ?? 0) > 3) bad('more than 3 splits');
    if (q.shape === 'table' && !q.group_by?.length) bad('a ranked chart without a split');
    if (q.shape === 'scalar' && q.group_by?.length) bad('one number with a split');
    if (built.viz?.id === 'map' && q.group_by?.join() !== 'country') bad('a map that is not by country');
    const back = describe(vocab, q);
    if (!back.ok) bad(`the sentence cannot read it back (${back.reasons.join(', ')})`);
    else if (JSON.stringify(queryOf(vocab, back.sentence, q.shape, q.id)) !== JSON.stringify(q)) bad('does not round-trip through the sentence');
  }
  if (problems.length) console.warn(`[examples] ${problems.length} invalid example(s):\n  ${problems.join('\n  ')}`);
  return problems;
}
