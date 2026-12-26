// The widget model: what each type is, its defaults, and how it turns into queries.
import type {
  Dashboard, FunnelSpec, Query, QueryResult, QuerySeries, QueryShape, Schema, SeriesResult,
  StreamSpec, TableResult, Widget, WidgetDisplay, WidgetLayout, WidgetQuery, WidgetType,
} from '../api/types';
import { applyVarsToQuery, type VarValues } from './vars';

export type WidgetKind = 'query' | 'funnel' | 'stream' | 'monitors' | 'none';

export interface WidgetTypeDef {
  type: WidgetType;
  label: string;
  hint: string;
  kind: WidgetKind;
  /** Query shape for `kind: 'query'`. */
  shape: QueryShape | null;
  size: { w: number; h: number };
}

export const WIDGET_TYPES: WidgetTypeDef[] = [
  { type: 'timeseries', label: 'Time series', hint: 'Lines, areas or bars over time', kind: 'query', shape: 'timeseries', size: { w: 6, h: 3 } },
  { type: 'value', label: 'Value', hint: 'One big number with its change', kind: 'query', shape: 'scalar', size: { w: 3, h: 2 } },
  { type: 'toplist', label: 'Top list', hint: 'Ranked horizontal bars', kind: 'query', shape: 'table', size: { w: 4, h: 4 } },
  { type: 'table', label: 'Table', hint: 'Sortable groups and measures', kind: 'query', shape: 'table', size: { w: 6, h: 4 } },
  { type: 'pie', label: 'Donut', hint: 'Share of a whole, few parts', kind: 'query', shape: 'table', size: { w: 4, h: 3 } },
  { type: 'geomap', label: 'World map', hint: 'Choropleth by country', kind: 'query', shape: 'table', size: { w: 6, h: 4 } },
  { type: 'funnel', label: 'Funnel', hint: 'Ordered step conversion', kind: 'funnel', shape: null, size: { w: 6, h: 4 } },
  { type: 'stream', label: 'Live stream', hint: 'Tail rows as they arrive', kind: 'stream', shape: null, size: { w: 6, h: 4 } },
  { type: 'uptime', label: 'Uptime', hint: 'Monitor status bars', kind: 'monitors', shape: null, size: { w: 6, h: 3 } },
  { type: 'note', label: 'Note', hint: 'Text and links', kind: 'none', shape: null, size: { w: 4, h: 2 } },
];

export const widgetDef = (type: WidgetType): WidgetTypeDef =>
  WIDGET_TYPES.find((d) => d.type === type) ?? WIDGET_TYPES[0];

export const isQuery = (q: WidgetQuery | undefined): q is Query =>
  !!q && Array.isArray((q as Query).series);
export const isFunnel = (q: WidgetQuery | undefined): q is FunnelSpec =>
  !!q && Array.isArray((q as FunnelSpec).steps);
export const isStream = (q: WidgetQuery | undefined): q is StreamSpec =>
  !!q && typeof (q as StreamSpec).dataset === 'string' && !isQuery(q) && !isFunnel(q);

export const uid = (prefix = 'w'): string =>
  `${prefix}${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;

export function defaultDataset(schema: Schema | null | undefined): string {
  return schema?.datasets.find((d) => d.name === 'events')?.name ?? schema?.datasets[0]?.name ?? 'events';
}

export const SERIES_KEYS = 'abcdefgh';

export function nextSeriesKey(series: QuerySeries[]): string {
  const used = new Set(series.map((s) => s.key));
  for (const k of SERIES_KEYS) if (!used.has(k)) return k;
  return `s${series.length}`;
}

export function defaultQuery(schema: Schema | null | undefined, shape: QueryShape, id = 'q'): Query {
  const dataset = defaultDataset(schema);
  const q: Query = { id, shape, series: [{ key: 'a', dataset, agg: 'count' }] };
  if (shape === 'table') {
    const ds = schema?.datasets.find((d) => d.name === dataset);
    const dim = ds?.fields.find((f) => f.role === 'dimension');
    q.group_by = dim ? [dim.name] : [];
    q.limit = 10;
  }
  return q;
}

export function defaultFunnel(): FunnelSpec {
  return {
    steps: [
      { label: 'Step 1', filter: 'name:pageview' },
      { label: 'Step 2', filter: '' },
    ],
    window_ms: 86_400_000,
    actor: 'visitor',
    filter: '',
    group_by: null,
  };
}

/** Re-shape a widget's query when its type changes, keeping whatever still applies. */
export function queryForType(type: WidgetType, prev: WidgetQuery | undefined, schema: Schema | null | undefined, id: string): WidgetQuery | undefined {
  const def = widgetDef(type);
  switch (def.kind) {
    case 'query': {
      const shape = def.shape!;
      const base = isQuery(prev) ? { ...prev, id, shape } : defaultQuery(schema, shape, id);
      if (shape === 'scalar') {
        delete base.group_by;
        delete base.limit;
      } else if (shape === 'table') {
        if (!base.group_by?.length) {
          const ds = schema?.datasets.find((d) => d.name === base.series[0]?.dataset);
          const country = type === 'geomap' ? ds?.fields.find((f) => f.name === 'country') : undefined;
          const dim = country ?? ds?.fields.find((f) => f.role === 'dimension');
          base.group_by = dim ? [dim.name] : [];
        }
        if (type === 'geomap') {
          base.group_by = ['country'];
          base.limit = 300;
        } else base.limit = base.limit && base.limit !== 300 ? base.limit : type === 'pie' ? 6 : 10;
      }
      return base;
    }
    case 'funnel':
      return isFunnel(prev) ? prev : defaultFunnel();
    case 'stream':
      return isStream(prev) ? prev : { dataset: defaultDataset(schema), filter: '' };
    default:
      return undefined;
  }
}

export function newWidget(type: WidgetType, schema: Schema | null | undefined, layout: WidgetLayout): Widget {
  const def = widgetDef(type);
  const id = uid();
  const w: Widget = { id, type, title: def.label, layout, query: queryForType(type, undefined, schema, id) };
  if (type === 'timeseries') w.display = { style: 'line', unit: '', stacked: false };
  else if (type === 'note') {
    w.title = 'Note';
    w.display = { text: 'Write a note. **Bold**, *italic*, `code`, [links](https://example.com) and lists work.' };
  } else if (def.kind === 'query') w.display = { unit: '' };
  if (type === 'value') w.display = { unit: '', sparkline: true };
  return w;
}

export const SPARK_SUFFIX = '~spark';

/** The `/api/query` entries a widget needs (none for funnel, stream, uptime and note). */
export function widgetQueries(w: Widget, vars: VarValues): Query[] {
  const def = widgetDef(w.type);
  if (def.kind !== 'query' || !isQuery(w.query) || !w.query.series.length) return [];
  const q = applyVarsToQuery({ ...w.query, id: w.id, shape: def.shape! }, vars);
  if (w.type === 'value' && w.display?.sparkline) {
    const spark: Query = { ...q, id: w.id + SPARK_SUFFIX, shape: 'timeseries' };
    delete spark.compare;
    delete spark.group_by;
    delete spark.limit;
    return [q, spark];
  }
  return [q];
}

/** Place a new widget below everything else. */
export function nextLayout(widgets: Widget[], size: { w: number; h: number }): WidgetLayout {
  const bottom = widgets.reduce((m, w) => Math.max(m, w.layout.y + w.layout.h), 0);
  // Reuse free space to the right of the last row when it fits.
  const last = widgets.filter((w) => w.layout.y + w.layout.h === bottom);
  const right = last.reduce((m, w) => Math.max(m, w.layout.x + w.layout.w), 0);
  const top = last.reduce((m, w) => Math.min(m, w.layout.y), bottom);
  if (last.length && right + size.w <= 12 && bottom - top >= size.h) return { x: right, y: top, ...size };
  return { x: 0, y: bottom, ...size };
}

export function groupLabel(group: SeriesResult['group']): string {
  const vals = Object.values(group);
  return vals.map((v) => (v === null || v === '' ? '(none)' : String(v))).join(' · ');
}

/** Legend name of a result series: the group when grouped, prefixed by the label when several measures share a chart. */
export function seriesName(s: SeriesResult, multiMeasure: boolean): string {
  const g = groupLabel(s.group);
  if (!g) return s.label || s.key;
  return multiMeasure ? `${s.label || s.key} · ${g}` : g;
}

export const seriesId = (s: SeriesResult): string => `${s.key}|${JSON.stringify(s.group)}`;

export function tableValueColumns(t: TableResult): number[] {
  return t.columns.map((c, i) => (c.kind === 'value' ? i : -1)).filter((i) => i >= 0);
}

export function tableGroupLabel(t: TableResult, row: TableResult['rows'][number]): string {
  const parts = t.columns
    .map((c, i) => (c.kind === 'group' ? row[i] : undefined))
    .filter((v) => v !== undefined)
    .map((v) => (v === null || v === '' ? '(none)' : String(v)));
  return parts.length ? parts.join(' · ') : 'All';
}

// ------------------------------------------------------------------ CSV

function csvCell(v: unknown): string {
  if (v === null || v === undefined) return '';
  let s = typeof v === 'object' ? JSON.stringify(v) : String(v);
  // a spreadsheet would run text that starts like this as a formula, and visitors choose the text
  if (typeof v !== 'number' && /^[=+\-@\t\r]/.test(s)) s = `'${s}`;
  return /[",\n\r]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
}

export function toCsv(header: string[], rows: unknown[][]): string {
  return [header, ...rows].map((r) => r.map(csvCell).join(',')).join('\r\n') + '\r\n';
}

export function resultToCsv(r: QueryResult): string | null {
  if (r.error !== undefined || !r.shape) return null;
  if (r.shape === 'timeseries') {
    const multi = new Set(r.series.map((s) => s.key)).size > 1;
    return toCsv(
      ['time', ...r.series.map((s) => seriesName(s, multi))],
      r.times.map((t, i) => [new Date(t).toISOString(), ...r.series.map((s) => s.values[i])]),
    );
  }
  if (r.shape === 'scalar') {
    return toCsv(['key', 'label', 'value', 'previous'], r.values.map((v) => [v.key, v.label, v.value, v.prev ?? '']));
  }
  return toCsv(r.columns.map((c) => c.label || c.name), r.rows);
}

export function download(filename: string, content: string, mime = 'text/plain'): void {
  const url = URL.createObjectURL(new Blob([content], { type: `${mime};charset=utf-8` }));
  const a = document.createElement('a');
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export const slug = (s: string): string =>
  s.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'untitled';

/** Strip server-owned fields so a document can be exported, duplicated or re-imported. */
export function portableDashboard(d: Dashboard): Dashboard {
  const { id: _id, updated_at: _u, ...rest } = d;
  return rest;
}

/** Minimal validation for an imported document. Throws with a readable message. */
export function parseDashboard(text: string): Dashboard {
  let doc: unknown;
  try {
    doc = JSON.parse(text);
  } catch {
    throw new Error('That file is not valid JSON.');
  }
  if (!doc || typeof doc !== 'object' || Array.isArray(doc)) throw new Error('Expected a dashboard object.');
  const d = doc as Partial<Dashboard>;
  if (!Array.isArray(d.widgets)) throw new Error('The document has no "widgets" array.');
  for (const w of d.widgets) {
    if (!w || typeof w !== 'object' || typeof w.type !== 'string' || !w.layout) {
      throw new Error('Every widget needs a "type" and a "layout".');
    }
    if (!w.id) w.id = uid();
  }
  // A pin names a project of the server the file came from: an imported dashboard starts
  // unpinned (it follows the project in the top bar) and can be pinned again here.
  const { project: _p, source: _s, ...rest } = d;
  return { ...rest, title: typeof d.title === 'string' && d.title ? d.title : 'Imported dashboard', widgets: d.widgets };
}

// -------------------------------------------------------------- Explore link

export type ExploreViz = 'timeseries' | 'value' | 'toplist' | 'table' | 'pie' | 'geomap';

/** What Explore keeps in its `?q=` parameter. */
export interface ExploreState {
  query: Query;
  viz: ExploreViz;
  display?: WidgetDisplay;
}

export function encodeExplore(s: ExploreState): string {
  return `/explore?q=${encodeURIComponent(JSON.stringify(s))}`;
}

export function decodeExplore(raw: string | null): ExploreState | null {
  if (!raw) return null;
  try {
    const s = JSON.parse(raw) as Partial<ExploreState>;
    if (!s || !isQuery(s.query) || !s.query.series.length || !s.viz || widgetDef(s.viz).kind !== 'query') return null;
    return { query: s.query, viz: s.viz, display: s.display };
  } catch {
    return null;
  }
}

/** Open a query-backed widget in Explore, with template variables already substituted. */
export function exploreHref(w: Widget, vars: VarValues): string {
  if (!isQuery(w.query)) return '/explore';
  const query = applyVarsToQuery({ ...w.query, id: 'explore', shape: widgetDef(w.type).shape! }, vars);
  return encodeExplore({ query, viz: w.type as ExploreViz, display: w.display });
}
