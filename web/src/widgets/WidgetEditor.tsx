// Widget editor: type, visual query builder, display options, with a live preview
// and the raw query as JSON.
import { useCallback, useMemo, useState } from 'react';
import type { Actor, FunnelSpec, Query, Schema, SeriesStyle, StreamSpec, Unit, Widget, WidgetDisplay, WidgetType } from '../api/types';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Field, Modal, Segmented, Toggle } from '../components/Overlay';
import { QueryBuilder, type QueryBuilderFeatures } from '../components/QueryBuilder';
import { HowCalculated } from '../components/SentenceBuilder/HowCalculated';
import { SentenceBuilder } from '../components/SentenceBuilder/SentenceBuilder';
import { ErrorState, Loading } from '../components/States';
import { UNITS } from '../lib/format';
import { useVocabulary } from '../lib/catalog';
import { useBatchQuery, useDebounced, useSchema } from '../lib/hooks';
import { describe, titleOf, type VizOption } from '../lib/measures';
import { applyVarsToQuery, type VarValues } from '../lib/vars';
import { isFunnel, isQuery, isStream, queryForType, SPARK_SUFFIX, WIDGET_TYPES, widgetDef, widgetQueries } from '../lib/widgets';
import { WidgetBody } from './WidgetBody';

export interface WidgetEditorProps {
  widget: Widget;
  /** Current template variable values, used for the preview. */
  vars: VarValues;
  /** True when adding rather than editing. */
  isNew?: boolean;
  onSave: (w: Widget) => void;
  onClose: () => void;
}

const FEATURES: Partial<Record<WidgetType, QueryBuilderFeatures>> = {
  timeseries: { groupBy: true, limit: true, compare: true },
  value: { groupBy: false, limit: false, compare: true },
  toplist: { groupBy: true, limit: true, compare: true },
  table: { groupBy: true, limit: true, compare: true },
  pie: { groupBy: true, limit: true, compare: false },
  geomap: { groupBy: true, limit: false, compare: false, lockedGroupBy: ['country'] },
};

const WINDOWS: { label: string; ms: number }[] = [
  { label: '30 minutes', ms: 1_800_000 },
  { label: '1 hour', ms: 3_600_000 },
  { label: '1 day', ms: 86_400_000 },
  { label: '7 days', ms: 604_800_000 },
  { label: '30 days', ms: 2_592_000_000 },
];

export function WidgetEditor({ widget, vars, isNew, onSave, onClose }: WidgetEditorProps) {
  const { schema, error: schemaError, reload: reloadSchema } = useSchema();
  const [draft, setDraft] = useState<Widget>(widget);
  const [tab, setTab] = useState<'preview' | 'json'>('preview');
  // The sentence is the default way to ask; Advanced edits the same query in full detail.
  const [mode, setMode] = useState<'sentence' | 'advanced'>('sentence');
  const { vocab } = useVocabulary();
  const def = widgetDef(draft.type);
  const live = useDebounced(draft, 350);
  const varNames = useMemo(() => Object.keys(vars), [vars]);

  const queries = useMemo(() => widgetQueries(live, vars), [live, vars]);
  const batch = useBatchQuery(queries, { report: false });
  const result = batch.results[live.id];
  const spark = batch.results[live.id + SPARK_SUFFIX];
  const [ownMs, setOwnMs] = useState<number | null>(null);
  const meta = result && result.error === undefined ? result.meta : undefined;

  const setDisplay = (patch: Partial<WidgetDisplay>) => setDraft((d) => ({ ...d, display: { ...d.display, ...patch } }));

  const changeType = (type: WidgetType) =>
    setDraft((d) => {
      const next: Widget = { ...d, type, query: queryForType(type, d.query, schema, d.id) };
      if (!next.query) delete next.query;
      if (d.title === widgetDef(d.type).label || !d.title) next.title = widgetDef(type).label;
      if (type === 'timeseries') next.display = { style: 'line', unit: '', stacked: false, ...d.display };
      if (type === 'note' && next.display?.text === undefined) next.display = { ...next.display, text: '' };
      return next;
    });

  /** The title the sentence would give this widget: kept in step until someone types their own. */
  const autoTitle = (w: Widget): string => (vocab && isQuery(w.query) && widgetDef(w.type).kind === 'query' ? titleOf(vocab, describe(vocab, w.query), w.query) : '');
  const titleIsAuto = (w: Widget): boolean => !w.title || w.title === widgetDef(w.type).label || w.title === autoTitle(w);

  const onSentence = (q: Query, display?: Partial<WidgetDisplay>) =>
    setDraft((d) => {
      const next: Widget = { ...d, query: q };
      if (display) {
        // a new measure brings its own unit, colouring and per-column units
        const { columns: _c, invert: _i, ...rest } = d.display ?? {};
        next.display = { ...rest, ...display };
      }
      if (titleIsAuto(d)) next.title = autoTitle(next) || d.title;
      return next;
    });

  const onVizOption = (o: VizOption) =>
    setDraft((d) => {
      const next: Widget = { ...d, type: o.type, query: queryForType(o.type, d.query, schema, d.id) };
      if (o.type === 'timeseries') next.display = { unit: '', ...d.display, style: o.style ?? 'line', stacked: !!o.stacked };
      if (titleIsAuto(d)) next.title = autoTitle(next) || widgetDef(o.type).label;
      return next;
    });

  const resolve = useCallback((q: Query) => applyVarsToQuery(q, vars), [vars]);

  const json = useMemo(() => JSON.stringify(def.kind === 'none' || def.kind === 'monitors' ? { display: draft.display ?? {} } : draft.query ?? {}, null, 2), [draft, def.kind]);

  return (
    <Modal
      size="full"
      title={isNew ? 'Add widget' : 'Edit widget'}
      onClose={onClose}
      className="editor"
      footer={
        <>
          <span className="editor__foot-hint">Changes apply to the dashboard when you save it.</span>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" onClick={() => onSave(draft)}>
            <Icon name="check" size={14} /> {isNew ? 'Add to dashboard' : 'Done'}
          </button>
        </>
      }
    >
      <div className="editor__grid">
        <section className="editor__preview">
          <div className="editor__tabs">
            <Segmented
              size="sm"
              ariaLabel="Preview or JSON"
              value={tab}
              options={[{ value: 'preview', label: 'Preview' }, { value: 'json', label: 'JSON' }]}
              onChange={setTab}
            />
            <span className="editor__title">{draft.title || def.label}</span>
            <span className="widget__spacer" />
            {def.kind === 'query' && vocab && isQuery(live.query) && <HowCalculated vocab={vocab} query={queries[0] ?? live.query} meta={meta} />}
            <LatencyBadge ms={def.kind === 'query' ? meta?.ms : ownMs} source={meta?.source} rows={meta?.rows} stale={batch.loading} />
          </div>
          <div className="editor__stage">
            {tab === 'preview' ? (
              <div className={`widget__body${batch.pending.has(live.id) && result ? ' is-refreshing' : ''}`}>
                <WidgetBody widget={live} vars={vars} result={result} spark={spark} batchError={batch.error} onLatency={setOwnMs} />
              </div>
            ) : (
              <div className="editor__json">
                <button type="button" className="btn btn--sm editor__copy" onClick={() => void navigator.clipboard?.writeText(json)}>
                  <Icon name="copy" size={13} /> Copy
                </button>
                <pre>{json}</pre>
              </div>
            )}
          </div>
        </section>

        <section className="editor__config">
          <div className="editor__section">
            <h4 className="editor__h">Visualisation</h4>
            <div className="typegrid" role="radiogroup" aria-label="Widget type">
              {WIDGET_TYPES.map((t) => (
                <button
                  key={t.type}
                  type="button"
                  role="radio"
                  aria-checked={draft.type === t.type}
                  className={`typegrid__btn${draft.type === t.type ? ' is-on' : ''}`}
                  onClick={() => changeType(t.type)}
                  title={t.hint}
                >
                  <TypeGlyph type={t.type} />
                  <span>{t.label}</span>
                </button>
              ))}
            </div>
          </div>

          <div className="editor__section">
            <h4 className="editor__h editor__h--row">
              {def.kind === 'query' ? 'Question' : def.kind === 'funnel' ? 'Steps' : def.kind === 'stream' ? 'Stream' : def.kind === 'none' ? 'Text' : 'Source'}
              {def.kind === 'query' && (
                <Segmented
                  size="sm"
                  ariaLabel="How to build the question"
                  value={mode}
                  options={[{ value: 'sentence', label: 'Sentence' }, { value: 'advanced', label: 'Advanced', title: 'Series, formulas and every option' }]}
                  onChange={setMode}
                />
              )}
            </h4>
            {def.kind === 'query' && mode === 'sentence' && vocab && isQuery(draft.query) && draft.type !== 'funnel' && draft.type !== 'note' && draft.type !== 'stream' && draft.type !== 'uptime' && (
              <SentenceBuilder
                vocab={vocab}
                value={draft.query}
                onChange={onSentence}
                viz={draft.type}
                display={draft.display}
                onViz={onVizOption}
                variables={varNames}
                resolve={resolve}
                result={result}
                onAdvanced={() => setMode('advanced')}
              />
            )}
            {def.kind === 'query' && (mode === 'advanced' || !vocab) &&
              (schema && isQuery(draft.query) ? (
                <QueryBuilder
                  schema={schema}
                  value={draft.query}
                  onChange={(q) => setDraft((d) => ({ ...d, query: q }))}
                  features={FEATURES[draft.type]}
                  variables={varNames}
                />
              ) : schemaError ? (
                <ErrorState message={schemaError} onRetry={reloadSchema} />
              ) : (
                <Loading label="Loading schema" />
              ))}
            {def.kind === 'funnel' && isFunnel(draft.query) && (
              <FunnelEditor value={draft.query} schema={schema} variables={varNames} onChange={(q) => setDraft((d) => ({ ...d, query: q }))} />
            )}
            {def.kind === 'stream' && isStream(draft.query) && (
              <StreamEditor value={draft.query} schema={schema} variables={varNames} onChange={(q) => setDraft((d) => ({ ...d, query: q }))} />
            )}
            {def.kind === 'none' && (
              <textarea
                className="input editor__note"
                rows={8}
                value={draft.display?.text ?? ''}
                placeholder={'## Heading\nPlain text, **bold**, *italic*, `code`, [a link](https://…)\n- and lists'}
                onChange={(e) => setDisplay({ text: e.target.value })}
              />
            )}
            {def.kind === 'monitors' && <p className="editor__info">Shows every uptime monitor with its last 24 hours. Monitors are managed on the Uptime page.</p>}
          </div>

          <div className="editor__section">
            <h4 className="editor__h">Display</h4>
            <div className="formrow">
              <Field label="Title" grow>
                <input className="input" value={draft.title} onChange={(e) => setDraft((d) => ({ ...d, title: e.target.value }))} placeholder={def.label} />
              </Field>
              {draft.type === 'timeseries' && (
                <>
                  <div className="field">
                    <span className="field__label">Style</span>
                    <Segmented<SeriesStyle>
                      ariaLabel="Chart style"
                      value={draft.display?.style ?? 'line'}
                      options={[{ value: 'line', label: 'Line' }, { value: 'area', label: 'Area' }, { value: 'bars', label: 'Bars' }]}
                      onChange={(style) => setDisplay({ style })}
                    />
                  </div>
                  <div className="field">
                    <span className="field__label">Stack</span>
                    <Toggle checked={!!draft.display?.stacked} onChange={(stacked) => setDisplay({ stacked })} label="Stacked" />
                  </div>
                </>
              )}
              {def.kind === 'query' && (
                <>
                  <Field label="Unit">
                    <select className="select" value={draft.display?.unit ?? ''} onChange={(e) => setDisplay({ unit: e.target.value as Unit })}>
                      {UNITS.map((u) => <option key={u.value} value={u.value}>{u.label}</option>)}
                    </select>
                  </Field>
                  <Field label="Decimals">
                    <select
                      className="select"
                      value={draft.display?.decimals ?? 'auto'}
                      onChange={(e) => setDisplay({ decimals: e.target.value === 'auto' ? null : Number(e.target.value) })}
                    >
                      <option value="auto">Auto</option>
                      {[0, 1, 2, 3, 4].map((n) => <option key={n} value={n}>{n}</option>)}
                    </select>
                  </Field>
                </>
              )}
              {draft.type === 'value' && (
                <div className="field" title="Colours the change against the previous period: green when the number falls, red when it rises (latency, error rate, bounce rate)">
                  <span className="field__label">Change</span>
                  <Toggle checked={!!draft.display?.invert} onChange={(invert) => setDisplay({ invert })} label="Lower is better" />
                </div>
              )}
              {draft.type === 'value' && (
                <div className="field">
                  <span className="field__label">Trend</span>
                  <Toggle checked={!!draft.display?.sparkline} onChange={(sparkline) => setDisplay({ sparkline })} label="Sparkline" />
                </div>
              )}
            </div>
          </div>
        </section>
      </div>
    </Modal>
  );
}

function FunnelEditor({ value, schema, variables, onChange }: { value: FunnelSpec; schema: Schema | null; variables: string[]; onChange: (f: FunnelSpec) => void }) {
  const events = schema?.datasets.find((d) => d.name === 'events') ?? null;
  const set = (patch: Partial<FunnelSpec>) => onChange({ ...value, ...patch });
  const setStep = (i: number, patch: Partial<FunnelSpec['steps'][number]>) => set({ steps: value.steps.map((s, j) => (j === i ? { ...s, ...patch } : s)) });
  const dims = events?.fields.filter((f) => f.role === 'dimension' && f.type !== 'text').map((f) => f.name) ?? [];
  return (
    <div className="qb">
      <div className="qb__series">
        {value.steps.map((s, i) => (
          <div className="qb__row" key={i}>
            <span className="qb__key">{i + 1}</span>
            <input className="input qb__label qb__label--wide" value={s.label} placeholder={`Step ${i + 1}`} aria-label={`Label of step ${i + 1}`} onChange={(e) => setStep(i, { label: e.target.value })} />
            <span className="qb__word">where</span>
            <FilterInput className="qb__filter" value={s.filter} onChange={(filter) => setStep(i, { filter })} dataset={events} variables={variables} placeholder="name:signup" ariaLabel={`Filter of step ${i + 1}`} />
            <button type="button" className="iconbtn" disabled={value.steps.length <= 2} onClick={() => set({ steps: value.steps.filter((_, j) => j !== i) })} aria-label={`Remove step ${i + 1}`}>
              <Icon name="x" size={14} />
            </button>
          </div>
        ))}
        <div className="qb__add">
          <button type="button" className="btn btn--sm btn--ghost" onClick={() => set({ steps: [...value.steps, { label: `Step ${value.steps.length + 1}`, filter: '' }] })}>
            <Icon name="plus" size={13} /> Step
          </button>
          <span className="qb__hint">Steps must happen in order, within the window of the first.</span>
        </div>
      </div>
      <div className="qb__opts">
        <div className="qb__opt qb__opt--grow">
          <span className="qb__optlabel">Filter all steps</span>
          <FilterInput value={value.filter ?? ''} onChange={(filter) => set({ filter })} dataset={events} variables={variables} placeholder={variables.length ? `e.g. project:$${variables[0]}` : 'applies to every step'} />
        </div>
        <div className="qb__opt">
          <span className="qb__optlabel">Counted by</span>
          <Segmented<Actor>
            size="sm"
            ariaLabel="Actor"
            value={value.actor}
            options={[{ value: 'visitor', label: 'Visitor' }, { value: 'user', label: 'User' }, { value: 'session', label: 'Session' }]}
            onChange={(actor) => set({ actor })}
          />
        </div>
        <div className="qb__opt">
          <span className="qb__optlabel">Window</span>
          <select className="select" value={value.window_ms} onChange={(e) => set({ window_ms: Number(e.target.value) })}>
            {WINDOWS.map((w) => <option key={w.ms} value={w.ms}>{w.label}</option>)}
            {!WINDOWS.some((w) => w.ms === value.window_ms) && <option value={value.window_ms}>{value.window_ms} ms</option>}
          </select>
        </div>
        <div className="qb__opt">
          <span className="qb__optlabel">Break down by</span>
          <select className="select" value={value.group_by ?? ''} onChange={(e) => set({ group_by: e.target.value || null })}>
            <option value="">Nothing</option>
            {dims.map((d) => <option key={d} value={d}>{d}</option>)}
            {value.group_by && !dims.includes(value.group_by) && <option value={value.group_by}>{value.group_by}</option>}
          </select>
        </div>
      </div>
    </div>
  );
}

function StreamEditor({ value, schema, variables, onChange }: { value: StreamSpec; schema: Schema | null; variables: string[]; onChange: (s: StreamSpec) => void }) {
  const ds = schema?.datasets.find((d) => d.name === value.dataset) ?? null;
  return (
    <div className="formrow">
      <Field label="Dataset">
        <select className="select" value={value.dataset} onChange={(e) => onChange({ ...value, dataset: e.target.value })}>
          {(schema?.datasets ?? []).map((d) => <option key={d.name} value={d.name}>{d.label || d.name}</option>)}
          {!ds && <option value={value.dataset}>{value.dataset}</option>}
        </select>
      </Field>
      <div className="field field--grow">
        <span className="field__label">Only rows matching</span>
        <FilterInput value={value.filter} onChange={(filter) => onChange({ ...value, filter })} dataset={ds} variables={variables} placeholder="everything" />
      </div>
    </div>
  );
}

/** Tiny pictograms for the type picker. */
export function TypeGlyph({ type }: { type: WidgetType }) {
  const common = { width: 28, height: 18, viewBox: '0 0 28 18', fill: 'none', stroke: 'currentColor', strokeWidth: 1.4, strokeLinecap: 'round' as const, strokeLinejoin: 'round' as const, 'aria-hidden': true };
  switch (type) {
    case 'timeseries':
      return <svg {...common}><path d="M1 14l6-6 4 3 6-8 4 5 6-4" /></svg>;
    case 'value':
      return <svg {...common}><path d="M7 4.500 9.500 3v12M14 5.200c0-3 5.500-3 5.500.3 0 2.500-5.500 5.500-5.500 9.500h6" /></svg>;
    case 'toplist':
      return <svg {...common} strokeWidth={2.4}><path d="M2 3.500h23M2 9h15M2 14.500h8" /></svg>;
    case 'table':
      return <svg {...common}><rect x="1.500" y="1.500" width="25" height="15" rx="1.500" /><path d="M1.500 6.500h25M1.500 11.500h25M10 1.500v15" /></svg>;
    case 'pie':
      return <svg {...common}><circle cx="14" cy="9" r="7.200" /><circle cx="14" cy="9" r="3" /><path d="M14 1.800V6M19.800 13.200l-3.200-2.400" /></svg>;
    case 'geomap':
      return <svg {...common}><ellipse cx="14" cy="9" rx="12.500" ry="7.500" /><path d="M1.500 9h25M14 1.500c-4 2.500-4 12.500 0 15M14 1.500c4 2.500 4 12.500 0 15" /></svg>;
    case 'funnel':
      return <svg {...common} strokeWidth={2.400}><path d="M2 3.500h24M2 9h14M2 14.500h6" opacity=".9" /></svg>;
    case 'stream':
      return <svg {...common}><path d="M2 3.500h4M9 3.500h17M2 9h4M9 9h12M2 14.500h4M9 14.500h15" /></svg>;
    case 'uptime':
      return <svg {...common} strokeWidth={2.200}><path d="M3 3v12M7 3v12M11 3v12M15 8v7M19 3v12M23 3v12" /></svg>;
    default:
      return <svg {...common}><path d="M3 4h22M3 9h22M3 14h13" /></svg>;
  }
}
