// Explore: ask one question. The sentence builder is the default way to ask; "Advanced" is the
// detailed builder over the same query. The whole state lives in `?q=` so a view can be shared.
import { lazy, Suspense, useEffect, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import type { Query, QueryResult, SeriesStyle, Unit, WidgetDisplay } from '../api/types';
import { DataTable, type DataColumn } from '../components/DataTable';
import { FirstRun } from '../components/FirstRun';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Segmented, Toggle } from '../components/Overlay';
import { QueryBuilder, type QueryBuilderFeatures } from '../components/QueryBuilder';
import { ResultView } from '../components/ResultView';
import { SaveToDashboard } from '../components/SaveToDashboard';
import { HowCalculated } from '../components/SentenceBuilder/HowCalculated';
import { fitViz, narrowQuery, SentenceBuilder } from '../components/SentenceBuilder/SentenceBuilder';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { answerDigest } from '../lib/answer';
import { isEmptyInstall, useVocabulary } from '../lib/catalog';
import { formatBucket, formatValue, UNITS } from '../lib/format';
import { useBatchQuery, useDebounced } from '../lib/hooks';
import { describe, displayOf, makeSentence, queryOf, titleOf, type VizOption, type Vocabulary } from '../lib/measures';
import { useCan } from '../store/auth';
import { decodeExplore, download, queryForType, resultToCsv, seriesName, widgetDef, type ExploreState, type ExploreViz } from '../lib/widgets';
import { useTime } from '../store/time';
import './ExplorePage.css';

const ExamplesGallery = lazy(() => import('../components/ExamplesGallery'));

const VIZ: { value: ExploreViz; label: string }[] = [
  { value: 'timeseries', label: 'Time series' },
  { value: 'toplist', label: 'Top list' },
  { value: 'table', label: 'Table' },
  { value: 'value', label: 'Value' },
  { value: 'pie', label: 'Donut' },
  { value: 'geomap', label: 'Map' },
];

const FEATURES: Record<ExploreViz, QueryBuilderFeatures> = {
  timeseries: { groupBy: true, limit: true, compare: true },
  value: { groupBy: false, limit: false, compare: true },
  toplist: { groupBy: true, limit: true, compare: true },
  table: { groupBy: true, limit: true, compare: true },
  pie: { groupBy: true, limit: true, compare: false },
  geomap: { groupBy: true, limit: false, compare: false, lockedGroupBy: ['country'] },
};

const QUERY_ID = 'explore';

/** What `?q=` holds: the shared Explore link plus a hand-written title and the builder in use. */
interface State extends ExploreState {
  /** Set only when the title was typed by hand; otherwise it is generated from the question. */
  title?: string;
  mode?: 'advanced';
}

function decode(raw: string | null): State | null {
  const base = decodeExplore(raw);
  if (!base || !raw) return null;
  try {
    const extra = JSON.parse(raw) as Partial<State>;
    return { ...base, ...(typeof extra.title === 'string' && extra.title ? { title: extra.title } : {}), ...(extra.mode === 'advanced' ? { mode: 'advanced' as const } : {}) };
  } catch {
    return base;
  }
}

/** The first question a newcomer sees: about whatever this installation actually holds. */
function firstQuestion(vocab: Vocabulary, rows: Record<string, number> | null): State {
  const has = (id: string) => vocab.things.some((t) => t.id === id);
  const n = (ds: string) => rows?.[ds] ?? 0;
  const ownEvent = vocab.catalog.events.find((e) => e !== 'pageview' && has(`event:${e}`));
  const pick =
    has('visitors') && (vocab.catalog.events.includes('pageview') || !rows) ? 'visitors'
    : has('requests') && n('requests') > 0 ? 'requests'
    : ownEvent ? `event:${ownEvent}`
    : has('visitors') ? 'visitors'
    : vocab.things[0]?.id;
  const sentence = makeSentence({ terms: pick ? [{ sel: { thing: pick } }] : [] });
  const query = sentence.terms.length ? queryOf(vocab, sentence, 'timeseries', QUERY_ID) : { id: QUERY_ID, shape: 'timeseries' as const, series: [{ key: 'a', dataset: vocab.schema.datasets[0]?.name ?? 'events', agg: 'count' }] };
  return { query, viz: 'timeseries', display: { style: 'line', ...displayOf(vocab, sentence) } };
}

export default function ExplorePage() {
  const canEdit = useCan('editor');
  const { vocab, catalog, schemaError, reload: reloadSchema } = useVocabulary();
  const schema = vocab?.schema ?? null;
  const [params, setParams] = useSearchParams();
  const fromUrl = useMemo(() => decode(params.get('q')), []); // eslint-disable-line react-hooks/exhaustive-deps
  const [state, setState] = useState<State | null>(fromUrl);
  // No question in the link: this is someone arriving at an empty Explore.
  const [pristine, setPristine] = useState(!fromUrl);
  const [saving, setSaving] = useState(false);
  const [copied, setCopied] = useState(false);
  const zoom = useTime((s) => s.zoom);
  const zoomOut = useTime((s) => s.zoomOut);
  const shift = useRef(false);

  // A link opened from elsewhere in the app (the command palette, an example) while this page is
  // already showing: take the new question.
  const urlQ = params.get('q');
  const lastWritten = useRef<string | null>(urlQ);
  useEffect(() => {
    if (urlQ === lastWritten.current) return;
    lastWritten.current = urlQ;
    const next = decode(urlQ);
    if (next) {
      setState(next);
      setPristine(false);
    }
  }, [urlQ]);

  useEffect(() => {
    if (!state && vocab && catalog.loaded) setState(firstQuestion(vocab, catalog.rows));
  }, [vocab, catalog.loaded, catalog.rows, state]);

  const settled = useDebounced(state, 300);

  useEffect(() => {
    if (!settled || pristine) return;
    const q = JSON.stringify(settled);
    if (params.get('q') === q) return;
    lastWritten.current = q;
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        next.set('q', q);
        return next;
      },
      { replace: true },
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settled, pristine]);

  const queries = useMemo<Query[]>(
    () => (settled && settled.query.series.length ? [{ ...settled.query, id: QUERY_ID, shape: widgetDef(settled.viz).shape! }] : []),
    [settled],
  );
  const batch = useBatchQuery(queries);
  const result = batch.results[QUERY_ID];
  const meta = result && result.error === undefined ? result.meta : undefined;

  const edit = (fn: (s: State) => State) => {
    setPristine(false);
    setState((s) => (s ? fn(s) : s));
  };
  const setViz = (viz: ExploreViz) => edit((s) => ({ ...s, viz, query: queryForType(viz, s.query, schema, QUERY_ID) as Query }));
  const setDisplay = (patch: Partial<WidgetDisplay>) => edit((s) => ({ ...s, display: { ...s.display, ...patch } }));
  const onVizOption = (o: VizOption) =>
    edit((s) => ({
      ...s,
      viz: o.type,
      query: queryForType(o.type, s.query, schema, QUERY_ID) as Query,
      display: o.type === 'timeseries' ? { ...s.display, style: o.style ?? 'line', stacked: !!o.stacked } : s.display,
    }));
  const onSentence = (query: Query, display?: Partial<WidgetDisplay>) =>
    edit((s) => {
      if (!display) return { ...s, query };
      // a new measure brings its own unit, colouring and per-column units
      const { columns: _c, invert: _i, ...rest } = s.display ?? {};
      return { ...s, query, display: { ...rest, ...display } };
    });

  const described = useMemo(() => (vocab && state ? describe(vocab, state.query) : null), [vocab, state]);
  const autoTitle = vocab && state && described ? titleOf(vocab, described, state.query) : '';

  if (!state || !vocab) {
    return (
      <div className="page">
        <header className="page__head"><div><h1 className="page__title">Explore</h1></div></header>
        {schemaError ? <ErrorState message={schemaError} onRetry={reloadSchema} /> : <Loading label="Loading" />}
      </div>
    );
  }

  const csv = result ? resultToCsv(result) : null;
  const stale = batch.pending.has(QUERY_ID) && !!result;
  const advanced = state.mode === 'advanced';
  const title = state.title ?? autoTitle;
  const empty = isEmptyInstall(catalog);

  const narrow = (pairs: { field: string; value: string }[]) => {
    if (!pairs.length) return;
    edit((s) => {
      const query = narrowQuery(s.query, pairs, shift.current);
      const need = fitViz(s.viz, query);
      return need ? { ...s, viz: need, query: queryForType(need, query, schema, QUERY_ID) as Query } : { ...s, query };
    });
  };
  const groupPairs = (row: unknown[]): { field: string; value: string }[] => {
    if (!result || result.error !== undefined || result.shape !== 'table') return [];
    return result.columns.map((c, i) => (c.kind === 'group' ? { field: c.name, value: row[i] === null || row[i] === undefined ? '' : String(row[i]) } : null)).filter((p): p is { field: string; value: string } => !!p);
  };
  const canNarrow = !!result && result.error === undefined && result.shape === 'table' && (state.query.group_by?.length ?? 0) > 0;

  const copyLink = () => {
    const url = new URL(window.location.href);
    url.searchParams.set('q', JSON.stringify(state));
    void navigator.clipboard?.writeText(url.toString()).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };

  return (
    <div className="page page--explore">
      <header className="page__head">
        <div>
          <h1 className="page__title">Explore</h1>
          <p className="page__sub">Ask a question in plain words. The link in the address bar reproduces this view.</p>
        </div>
        <div className="page__actions">
          <LatencyBadge ms={meta?.ms} source={meta?.source} rows={meta?.rows} stale={batch.loading} />
          <button type="button" className="btn" onClick={copyLink}><Icon name={copied ? 'check' : 'link'} size={14} /> {copied ? 'Copied' : 'Copy link'}</button>
          <button type="button" className="btn" disabled={!csv} onClick={() => csv && download('explore.csv', csv, 'text/csv')}>
            <Icon name="download" size={14} /> CSV
          </button>
          {canEdit && (
            <button type="button" className="btn btn--primary" onClick={() => setSaving(true)}>
              <Icon name="save" size={14} /> Save to dashboard…
            </button>
          )}
        </div>
      </header>

      <section className="panel panel--pad ask">
        <div className="ask__mode">
          <Segmented
            size="sm"
            ariaLabel="How to build the question"
            value={advanced ? 'advanced' : 'sentence'}
            options={[{ value: 'sentence', label: 'Sentence' }, { value: 'advanced', label: 'Advanced', title: 'Series, formulas and every option' }]}
            onChange={(m) => edit((s) => ({ ...s, mode: m === 'advanced' ? 'advanced' : undefined }))}
          />
        </div>
        {advanced ? (
          <QueryBuilder schema={vocab.schema} value={state.query} onChange={(query) => edit((s) => ({ ...s, query }))} features={FEATURES[state.viz]} />
        ) : (
          <SentenceBuilder
            vocab={vocab}
            value={state.query}
            onChange={onSentence}
            viz={state.viz}
            display={state.display}
            onViz={onVizOption}
            result={result}
            onAdvanced={() => edit((s) => ({ ...s, mode: 'advanced' }))}
            suggestions={!empty}
          />
        )}
      </section>

      {advanced && (
        <div className="toolbar toolbar--wrap">
          <Segmented ariaLabel="Visualisation" value={state.viz} options={VIZ} onChange={setViz} />
          {state.viz === 'timeseries' && (
            <>
              <Segmented<SeriesStyle>
                ariaLabel="Chart style"
                value={state.display?.style ?? 'line'}
                options={[{ value: 'line', label: 'Line' }, { value: 'area', label: 'Area' }, { value: 'bars', label: 'Bars' }]}
                onChange={(style) => setDisplay({ style })}
              />
              <Toggle checked={!!state.display?.stacked} onChange={(stacked) => setDisplay({ stacked })} label="Stacked" />
            </>
          )}
          <label className="inline-field">
            <span>Unit</span>
            <select className="select" value={state.display?.unit ?? ''} onChange={(e) => setDisplay({ unit: e.target.value as Unit })}>
              {UNITS.map((u) => <option key={u.value} value={u.value}>{u.label}</option>)}
            </select>
          </label>
        </div>
      )}

      {empty ? (
        <FirstRun />
      ) : (
        <>
          <div className="ask__titlebar">
            <input
              className="ask__title"
              value={title}
              aria-label="Chart title"
              title="Generated from the question. Type to change it; clear it to get the generated title back."
              onChange={(e) => edit((s) => ({ ...s, title: e.target.value && e.target.value !== autoTitle ? e.target.value : undefined }))}
            />
            {state.title !== undefined && (
              <button type="button" className="btn btn--sm btn--ghost" onClick={() => edit((s) => ({ ...s, title: undefined }))} title={`Back to “${autoTitle}”`}>
                <Icon name="refresh" size={13} /> Generated title
              </button>
            )}
            <span className="widget__spacer" />
            <HowCalculated vocab={vocab} query={state.query} meta={meta} />
          </div>

          {batch.error && result && <ErrorStrip message={`Refresh failed: ${batch.error}`} onRetry={batch.refetch} />}

          <div
            className={`explore__result${state.viz === 'table' ? ' explore__result--single' : ''}${canNarrow ? ' explore__result--narrow' : ''}`}
            data-answer={answerDigest(result)}
            data-testid="explore-result"
            onClickCapture={(e) => {
              shift.current = e.shiftKey;
              if (!canNarrow || !result || result.error !== undefined || result.shape !== 'table') return;
              // a bar of the bar list: the n-th bar is the n-th row of the answer
              const row = (e.target as HTMLElement).closest('.barlist__row');
              const li = row?.parentElement;
              if (!li?.parentElement) return;
              const i = [...li.parentElement.children].indexOf(li);
              if (result.rows[i]) narrow(groupPairs(result.rows[i]));
            }}
          >
            {state.viz !== 'table' && (
              <section className="panel explore__chart">
                <div className={`widget__body${stale ? ' is-refreshing' : ''}`}>
                  {!result && batch.error ? (
                    <ErrorState message={batch.error} onRetry={batch.refetch} />
                  ) : (
                    <ResultView viz={state.viz} result={result} display={state.display} query={state.query} onZoom={zoom} onZoomOut={zoomOut} />
                  )}
                </div>
              </section>
            )}
            <section className="panel explore__table">
              <div className={`widget__body${stale ? ' is-refreshing' : ''}`}>
                {!result && batch.error ? (
                  <ErrorState message={batch.error} onRetry={batch.refetch} />
                ) : (
                  <ResultTable result={result} display={state.display} onRow={canNarrow ? (row) => narrow(groupPairs(row)) : undefined} />
                )}
              </div>
            </section>
          </div>
          {canNarrow && <p className="ask__hint">Click a bar or a row to keep only that value. Shift-click leaves it out.</p>}

          {pristine && (
            <Suspense fallback={null}>
              <ExamplesGallery compact heading="Or start from an example" />
            </Suspense>
          )}
        </>
      )}

      {saving && (
        <SaveToDashboard
          draft={{ type: state.viz, title, query: state.query, display: state.display }}
          onClose={() => setSaving(false)}
        />
      )}
    </div>
  );
}

/** Any result shape as a table — the chart's accessible twin. */
function ResultTable({ result, display, onRow }: { result: QueryResult | undefined; display?: WidgetDisplay; onRow?: (row: unknown[]) => void }) {
  const unit = display?.unit ?? '';
  const decimals = display?.decimals;
  const perColumn = display?.columns;
  const view = useMemo(() => {
    if (!result || result.error !== undefined || !result.shape) return null;
    if (result.shape === 'timeseries') {
      const multi = new Set(result.series.map((s) => s.key)).size > 1;
      const columns: DataColumn[] = [
        { key: 'time', label: 'Time', render: (v) => formatBucket(v as number, result.interval), mono: true },
        ...result.series.map((s, i) => ({
          key: `s${i}`,
          label: seriesName(s, multi),
          align: 'right' as const,
          render: (v: unknown) => formatValue(typeof v === 'number' ? v : null, perColumn?.[s.key]?.unit ?? unit, decimals),
        })),
      ];
      const rows = result.times.map((t, i) => [t, ...result.series.map((s) => s.values[i])]);
      return { columns, rows, sort: { index: 0, dir: 'desc' as const } };
    }
    if (result.shape === 'scalar') {
      const hasPrev = result.values.some((v) => v.prev !== undefined);
      const fmt = (v: unknown, row: unknown[]) => formatValue(typeof v === 'number' ? v : null, perColumn?.[String(row[0])]?.unit ?? unit, decimals);
      const columns: DataColumn[] = [
        { key: 'key', label: 'Key', mono: true },
        { key: 'label', label: 'Label' },
        { key: 'value', label: 'Value', align: 'right', render: fmt },
        ...(hasPrev ? [{ key: 'prev', label: 'Previous', align: 'right' as const, render: fmt }] : []),
      ];
      return { columns, rows: result.values.map((v) => [v.key, v.label, v.value, ...(hasPrev ? [v.prev ?? null] : [])]), sort: null };
    }
    const columns: DataColumn[] = result.columns.map((c) => ({
      key: c.name,
      label: c.label ?? c.name,
      ...(c.kind === 'value' ? { align: 'right' as const, render: (v: unknown) => formatValue(typeof v === 'number' ? v : null, perColumn?.[c.name]?.unit ?? unit, decimals) } : {}),
    }));
    return { columns, rows: result.rows as unknown[][], sort: null };
  }, [result, unit, decimals, perColumn]);

  if (!result) return <Loading />;
  if (result.error !== undefined) return <ErrorState message={result.error} />;
  if (!view) return <Empty />;
  // Keyed by shape: a sort chosen for the time column must not carry over to a ranked table.
  return <DataTable key={result.shape} columns={view.columns} rows={view.rows} initialSort={view.sort} dense emptyTitle="No data in this window" onRowClick={result.shape === 'table' ? onRow : undefined} />;
}
