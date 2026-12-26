// The examples gallery: ready-made questions grouped by goal, each with a live mini answer
// computed on this installation's data. Cards ask only once they scroll into view; the cards
// that become visible together share ONE /api/query batch, and answers are cached.
import { createContext, useCallback, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { Link } from 'react-router-dom';
import { postFunnel, postQuery, postRetention, tzOffsetMin } from '../api/client';
import type { Query, QueryResult, Unit } from '../api/types';
import { answerDigest, answerOf, type Answer } from '../lib/answer';
import { isEmptyInstall, useVocabulary } from '../lib/catalog';
import { checkExamples, EXAMPLE_GROUPS, GROUP_BLURB, resolveExamples, type Example, type ExampleGroup } from '../lib/examples';
import { delta, formatLatency, formatRatio, formatShort, formatValue } from '../lib/format';
import { fuzzyScore } from '../lib/fuzzy';
import { errorMessage } from '../lib/hooks';
import { valueLabel } from '../lib/measures';
import { useCan } from '../store/auth';
import { timeToParams, useTime } from '../store/time';
import { Sparkline } from './charts/Sparkline';
import { FirstRun } from './FirstRun';
import { Icon } from './Icon';
import { SaveToDashboard, type WidgetDraft } from './SaveToDashboard';
import { ErrorState, Loading } from './States';
import './ExamplesGallery.css';

// ------------------------------------------------------------- the batcher

type Mini =
  | { kind: 'query'; result: QueryResult }
  | { kind: 'text'; big: string; small: string; hasData: boolean }
  | { kind: 'error'; message: string };

interface Cached {
  at: number;
  mini: Mini;
}

/** Answers by `example id | time window`. Relative windows go stale after a minute. */
const cache = new Map<string, Cached>();
const FRESH_MS = 60_000;

export interface GalleryStats {
  requests: number;
  queries: number;
  serverMs: number;
}
/** Totals since the page loaded — shown under the gallery, and read by tests. */
export const galleryStats: GalleryStats = { requests: 0, queries: 0, serverMs: 0 };

interface Batcher {
  windowKey: string;
  get: (id: string) => Mini | undefined;
  ask: (ex: Example) => void;
  /** Bumped whenever answers land. */
  version: number;
}

const BatchCtx = createContext<Batcher | null>(null);

function useBatcher(): Batcher {
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  const windowKey = range ?? `${absFrom}-${absTo}`;
  const [version, setVersion] = useState(0);
  const queue = useRef(new Map<string, Example>());
  const inFlight = useRef(new Set<string>());
  const timer = useRef<number | null>(null);
  const alive = useRef(true);
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
      if (timer.current !== null) clearTimeout(timer.current);
    };
  }, []);

  const keyOf = useCallback((id: string) => `${id}|${windowKey}`, [windowKey]);
  const fresh = useCallback(
    (id: string): Mini | undefined => {
      const c = cache.get(keyOf(id));
      if (!c) return undefined;
      return range && Date.now() - c.at > FRESH_MS ? undefined : c.mini;
    },
    [keyOf, range],
  );

  const flush = useCallback(() => {
    timer.current = null;
    const items = [...queue.current.values()];
    queue.current.clear();
    if (!items.length) return;
    const { from, to } = useTime.getState();
    const done = (id: string, mini: Mini) => {
      cache.set(keyOf(id), { at: Date.now(), mini });
      inFlight.current.delete(keyOf(id));
    };
    const bump = () => alive.current && setVersion((v) => v + 1);

    const queries = items.filter((e) => e.kind === 'query' && e.query);
    for (let i = 0; i < queries.length; i += 64) {
      const chunk = queries.slice(i, i + 64);
      const body: Query[] = chunk.map((e) => ({ ...e.query!, id: e.id }));
      postQuery({ from, to, tz_offset_min: tzOffsetMin(), queries: body }).then(
        (res) => {
          galleryStats.requests += 1;
          galleryStats.queries += body.length;
          galleryStats.serverMs += res.ms;
          const byId = new Map(res.results.map((r) => [r.id, r]));
          for (const e of chunk) {
            const r = byId.get(e.id);
            done(e.id, r ? { kind: 'query', result: r } : { kind: 'error', message: 'The server did not answer this one' });
          }
          bump();
        },
        (err) => {
          for (const e of chunk) done(e.id, { kind: 'error', message: errorMessage(err) });
          bump();
        },
      );
    }
    for (const e of items) {
      if (e.kind === 'funnel' && e.funnel) {
        postFunnel({ ...e.funnel, from, to }).then(
          (res) => {
            galleryStats.requests += 1;
            galleryStats.serverMs += res.ms;
            const first = res.steps[0];
            const last = res.steps[res.steps.length - 1];
            done(e.id, { kind: 'text', big: first?.count ? formatRatio(last.conv_first) : '–', small: `of ${formatShort(first?.count ?? 0)} visitors reach “${last?.label ?? ''}”`, hasData: !!first?.count });
            bump();
          },
          (err) => (done(e.id, { kind: 'error', message: errorMessage(err) }), bump()),
        );
      } else if (e.kind === 'retention' && e.retention) {
        postRetention({ ...e.retention, tz_offset_min: tzOffsetMin(), from, to }).then(
          (res) => {
            galleryStats.requests += 1;
            galleryStats.serverMs += res.ms;
            let size = 0;
            let back = 0;
            for (const c of res.cohorts) {
              if (c.values[1] === null || c.values[1] === undefined) continue;
              size += c.size;
              back += c.values[1];
            }
            done(e.id, { kind: 'text', big: size ? formatRatio(back / size) : '–', small: `of ${formatShort(size)} signed-in users come back the next ${res.unit}`, hasData: size > 0 });
            bump();
          },
          (err) => (done(e.id, { kind: 'error', message: errorMessage(err) }), bump()),
        );
      }
    }
  }, [keyOf]);

  const ask = useCallback(
    (ex: Example) => {
      if (ex.missing || fresh(ex.id) || inFlight.current.has(keyOf(ex.id))) return;
      inFlight.current.add(keyOf(ex.id));
      queue.current.set(ex.id, ex);
      // Cards of one row (and one screenful) scroll into view together: collect them briefly.
      if (timer.current === null) timer.current = window.setTimeout(flush, 60);
    },
    [fresh, keyOf, flush],
  );

  // Shown whatever its age; `ask` decides whether it is fresh enough.
  const peek = useCallback((id: string) => cache.get(keyOf(id))?.mini, [keyOf]);
  return useMemo(() => ({ windowKey, get: peek, ask, version }), [windowKey, peek, ask, version]);
}

// ------------------------------------------------------------------- cards

function useInView<T extends HTMLElement>(): [React.RefObject<T | null>, boolean] {
  const ref = useRef<T>(null);
  const [seen, setSeen] = useState(false);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    if (typeof IntersectionObserver === 'undefined') {
      setSeen(true);
      return;
    }
    const io = new IntersectionObserver((entries) => setSeen(entries.some((e) => e.isIntersecting)), { rootMargin: '80px 0px' });
    io.observe(el);
    return () => io.disconnect();
  }, []);
  return [ref, seen];
}

function unitOf(ex: Example, key: string): Unit {
  return ex.display?.columns?.[key]?.unit ?? ex.display?.unit ?? '';
}

function MiniAnswer({ ex, answer }: { ex: Example; answer: Answer }) {
  if (!answer.hasData) return <p className="ex-card__none">Nothing in this time range</p>;
  const splitField = ex.query?.group_by?.length === 1 ? ex.query.group_by[0] : '';
  const fmt = (v: number | null, key: string) => {
    const u = unitOf(ex, key);
    return formatValue(v, u === '' && v !== null && Math.abs(v) >= 100_000 ? 'short' : u);
  };
  if (answer.kind === 'scalar') {
    const [first, ...rest] = answer.rows;
    const d = first.prev !== undefined ? delta(first.value, first.prev) : null;
    const tone = !d || d.dir === 'flat' ? '' : (d.dir === 'up') !== !!ex.display?.invert ? ' delta--good' : ' delta--bad';
    return (
      <div className="ex-mini ex-mini--number">
        <span className="ex-mini__big">{fmt(first.value, first.key)}</span>
        {d && <span className={`delta delta--${d.dir}${tone}`} title="Against the period before">{d.text}</span>}
        {rest.slice(0, 2).map((r) => <span className="ex-mini__also" key={r.key}>{r.label} {fmt(r.value, r.key)}</span>)}
      </div>
    );
  }
  if (answer.kind === 'table') {
    const top = Math.max(0, ...answer.rows.map((r) => Math.abs(r.value ?? 0)));
    return (
      <ol className="ex-mini ex-mini--rows">
        {answer.rows.map((r, i) => (
          <li key={`${r.label}|${i}`}>
            <span className="ex-mini__label" title={r.label}>{splitField ? valueLabel(splitField, r.label) : r.label}</span>
            <span className="ex-mini__value">{fmt(r.value, r.key)}</span>
            <span className="ex-mini__track" aria-hidden="true"><i style={{ width: `${top > 0 && r.value !== null ? Math.max(2, (Math.abs(r.value) / top) * 100) : 0}%` }} /></span>
          </li>
        ))}
      </ol>
    );
  }
  return (
    <div className="ex-mini ex-mini--trend">
      <div className="ex-mini__spark">
        {(answer.points ?? []).slice(0, 3).map((p, i) => (
          <Sparkline key={i} className="ex-mini__line" values={p} color={`var(--series-${i + 1})`} area={i === 0 && (answer.points?.length ?? 0) === 1} height="100%" />
        ))}
      </div>
      <ul className="ex-mini__legend">
        {answer.rows.slice(0, 3).map((r, i) => (
          <li key={`${r.label}|${i}`}>
            <i style={{ background: `var(--series-${i + 1})` }} aria-hidden="true" />
            <span className="ex-mini__label" title={r.label}>{splitField ? valueLabel(splitField, r.label) : r.label}</span>
            <span className="ex-mini__value">{fmt(r.value, r.key)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}

function Card({ ex, onAdd }: { ex: Example; onAdd?: (d: WidgetDraft) => void }) {
  const batcher = useContext(BatchCtx)!;
  const [ref, seen] = useInView<HTMLElement>();
  const [copied, setCopied] = useState(false);
  const mini = batcher.get(ex.id);
  useEffect(() => {
    if (seen) batcher.ask(ex);
    // `version`: a stale answer is asked for again once it has aged out
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [seen, batcher.windowKey, ex.id, !!ex.missing]);

  const answer = mini?.kind === 'query' ? answerOf(mini.result) : null;
  const queryError = mini?.kind === 'query' && mini.result.error !== undefined ? mini.result.error : mini?.kind === 'error' ? mini.message : null;

  const copy = () => {
    const sp = new URLSearchParams();
    timeToParams(useTime.getState(), sp);
    const time = sp.toString();
    void navigator.clipboard?.writeText(`${window.location.origin}${ex.href}${time ? `${ex.href.includes('?') ? '&' : '?'}${time}` : ''}`).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };
  const draft: WidgetDraft | null =
    ex.kind === 'query' && ex.query && ex.viz ? { type: ex.viz.type, title: ex.title ?? ex.question, query: ex.query, display: ex.display } : ex.kind === 'funnel' && ex.funnel ? { type: 'funnel', title: ex.question, query: ex.funnel } : null;
  const opens = ex.kind === 'funnel' ? 'Funnels' : ex.kind === 'retention' ? 'Retention' : 'Explore';

  return (
    <article ref={ref} className={`ex-card${ex.missing ? ' ex-card--missing' : ''}`} data-example={ex.id} data-answer={mini?.kind === 'query' ? answerDigest(mini.result) : mini?.kind === 'text' ? mini.big : ''}>
      <h3 className="ex-card__q">{ex.question}</h3>
      <div className="ex-card__answer">
        {ex.missing ? (
          <div className="ex-card__nodata">
            <strong>No data for this yet</strong>
            <span>{ex.missing.text} <Link to={`/help#${ex.missing.help}`}>How</Link></span>
          </div>
        ) : queryError ? (
          <p className="ex-card__none" title={queryError}>Could not answer this: {queryError}</p>
        ) : answer ? (
          <MiniAnswer ex={ex} answer={answer} />
        ) : mini?.kind === 'text' ? (
          mini.hasData ? (
            <div className="ex-mini ex-mini--number"><span className="ex-mini__big">{mini.big}</span><span className="ex-mini__also">{mini.small}</span></div>
          ) : (
            <p className="ex-card__none">Nothing in this time range</p>
          )
        ) : (
          <div className="ex-card__wait" aria-hidden="true" />
        )}
      </div>
      <div className="ex-card__actions">
        <Link className="btn btn--sm" to={ex.href} aria-label={`Open in ${opens}: ${ex.question}`}><Icon name="expand" size={13} /> Open</Link>
        {onAdd && draft && !ex.missing && (
          <button type="button" className="btn btn--sm btn--ghost" onClick={() => onAdd(draft)} aria-label={`Add to dashboard: ${ex.question}`}><Icon name="plus" size={13} /> Add to dashboard</button>
        )}
        <button type="button" className="btn btn--sm btn--ghost ex-card__copy" onClick={copy} title="Copy a link to this question" aria-label={`Copy link: ${ex.question}`}><Icon name={copied ? 'check' : 'link'} size={13} />{copied && <span>Copied</span>}</button>
      </div>
    </article>
  );
}

// ----------------------------------------------------------------- gallery

export interface ExamplesGalleryProps {
  /** A short version for an empty Explore or Dashboards page: one group at a time. */
  compact?: boolean;
  heading?: ReactNode;
}

const COMPACT_CARDS = 6;

export default function ExamplesGallery({ compact = false, heading }: ExamplesGalleryProps) {
  const { vocab, catalog, schemaError, reload } = useVocabulary();
  const canEdit = useCan('editor');
  const batcher = useBatcher();
  const [q, setQ] = useState('');
  const [group, setGroup] = useState<ExampleGroup | null>(null);
  const [adding, setAdding] = useState<WidgetDraft | null>(null);

  const examples = useMemo(() => (vocab && catalog.loaded ? resolveExamples(vocab, catalog) : []), [vocab, catalog]);
  useEffect(() => {
    if (import.meta.env.DEV && vocab) checkExamples(vocab);
  }, [vocab]);

  const shown = useMemo(() => {
    const needle = q.trim();
    return needle ? examples.filter((e) => fuzzyScore(needle, `${e.question} ${e.group} ${e.title ?? ''}`) > 0) : examples;
  }, [examples, q]);

  if (!vocab || !catalog.loaded) return schemaError ? <ErrorState message={schemaError} onRetry={reload} /> : <Loading label="Loading examples" />;
  if (isEmptyInstall(catalog)) return <FirstRun />;

  // Lead with a group that has data: a product-less server starts on Reliability, not on empty cards.
  const withData = EXAMPLE_GROUPS.filter((g) => examples.some((e) => e.group === g && !e.missing));
  const current = group ?? withData[0] ?? EXAMPLE_GROUPS[0];
  const groups = compact ? [current] : group ? [group] : EXAMPLE_GROUPS;
  const stats = galleryStats;

  return (
    <BatchCtx.Provider value={batcher}>
      <section className={`examples${compact ? ' examples--compact' : ''}`} aria-label="Examples" data-version={batcher.version}>
        {heading && <h2 className="examples__heading">{heading}</h2>}
        <div className="examples__bar">
          <div className="examples__groups" role="group" aria-label="Goal">
            {!compact && <button type="button" className={`tag${group === null ? ' is-on' : ''}`} onClick={() => setGroup(null)}>All</button>}
            {EXAMPLE_GROUPS.map((g) => (
              <button key={g} type="button" className={`tag${(compact ? current : group) === g ? ' is-on' : ''}`} onClick={() => setGroup(!compact && group === g ? null : g)}>{g}</button>
            ))}
          </div>
          {!compact && (
            <div className="search examples__search">
              <Icon name="search" size={14} />
              <input className="input" type="search" placeholder="Search the examples" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Search the examples" />
            </div>
          )}
        </div>

        {!compact && !catalog.events.includes('pageview') && vocab.schema.datasets.some((d) => d.name === 'events') && <FirstRun variant="product" />}

        {groups.map((g) => {
          const all = shown.filter((e) => e.group === g);
          if (!all.length) return null;
          const cards = compact ? all.slice(0, COMPACT_CARDS) : all;
          return (
            <div className="examples__group" key={g} id={`examples-${g.toLowerCase().replace(/[^a-z]+/g, '-')}`}>
              <div className="examples__grouphead">
                <h3>{g}</h3>
                <span>{GROUP_BLURB[g]}</span>
                {compact && <Link className="examples__all" to="/examples">All {examples.length} examples</Link>}
              </div>
              <div className="examples__grid">
                {cards.map((e) => <Card key={e.id} ex={e} onAdd={canEdit ? setAdding : undefined} />)}
              </div>
            </div>
          );
        })}
        {!shown.length && <p className="examples__empty">No example matches “{q}”.</p>}

        {!compact && stats.requests > 0 && (
          <p className="examples__cost" data-testid="gallery-cost">
            Answers so far: {stats.queries} {stats.queries === 1 ? 'question' : 'questions'} in {stats.requests} {stats.requests === 1 ? 'request' : 'requests'}, {formatLatency(stats.serverMs)} of server time. Only the cards in view are asked.
          </p>
        )}
      </section>
      {adding && <SaveToDashboard draft={adding} onClose={() => setAdding(null)} doneLabel="Back to the examples" />}
    </BatchCtx.Provider>
  );
}
