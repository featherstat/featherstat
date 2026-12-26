// The sentence builder: "Show [the number of] [pageviews] where [country is India] split by
// [source] over [the last 7 days] as [a line chart]". Every bracket is a token that opens a
// small searchable list. It reads and writes the same §3 Query the advanced builder edits.
import { useMemo, useState } from 'react';
import { Link } from 'react-router-dom';
import type { Query, QueryResult, WidgetDisplay } from '../../api/types';
import { andFilters, clauseKey, formatFilter, parseFilter, type Clause } from '../../lib/filterLang';
import {
  applySentence, autoTermLabel, cap, clauseWords, defaultHow, describe, displayOf, fieldLabel, filterFields, howChoices, MEASURE_GROUPS,
  queryDatasets, rangeWords, sameTerm, selWords, splitFields, suggestViz, thingOf, valueLabel, VIZ_OPTIONS, vizIdOf,
  type Described, type MeasureSel, type MeasureTerm, type Sentence, type Thing, type VizOption, type Vocabulary,
} from '../../lib/measures';
import type { ExploreViz } from '../../lib/widgets';
import { RANGE_PRESETS, useTime } from '../../store/time';
import { FilterInput } from '../FilterInput';
import { Icon } from '../Icon';
import { FilterEditor } from './FilterEditor';
import { PickToken, Token, type PickOption } from './parts';
import { useSplitSuggestions, type SplitSuggestions } from './suggest';
import './sentence.css';

export interface SentenceBuilderProps {
  vocab: Vocabulary;
  value: Query;
  /** `display` carries the unit and colouring inferred for a newly chosen measure. */
  onChange: (q: Query, display?: Partial<WidgetDisplay>) => void;
  viz: ExploreViz;
  display?: WidgetDisplay;
  onViz: (o: VizOption) => void;
  /** Template variable names, offered as filter values. */
  variables?: string[];
  /** Substitutes template variables before asking for suggestions. */
  resolve?: (q: Query) => Query;
  /** The current answer: its top rows become "Narrow to…" chips. */
  result?: QueryResult;
  /** Shown in the notice when the query holds something the sentence cannot show. */
  onAdvanced?: () => void;
  /** Ask the server for split suggestions (one batched request per question). */
  suggestions?: boolean;
}

const MAX_TERMS = 4;
const MAX_SPLITS = 3;

/** The chart type a question's shape forces, if the current one no longer fits. */
export function fitViz(viz: ExploreViz, q: Query): ExploreViz | null {
  const groups = q.group_by ?? [];
  if (!groups.length && viz !== 'timeseries' && viz !== 'value') return 'value';
  if (groups.length && viz === 'value') return 'toplist';
  if (viz === 'geomap' && !(groups.length === 1 && groups[0] === 'country')) return 'toplist';
  return null;
}

export const vizOption = (type: ExploreViz, display?: WidgetDisplay): VizOption => {
  const id = vizIdOf(type, display);
  return VIZ_OPTIONS.find((v) => v.id === id) ?? VIZ_OPTIONS[0];
};

/**
 * Add "field is value" (or, with `exclude`, "is not") to a query's filter — what a click on a
 * bar or a table row does. Keeping only one value of a field the question is split by removes
 * that split: it would be a single bar.
 */
export function narrowQuery(q: Query, pairs: { field: string; value: string }[], exclude: boolean): Query {
  const existing = parseFilter(q.filter);
  const added: Clause[] = pairs.map((p) =>
    p.value === '' ? { field: p.field, op: exclude ? 'set' : 'not_set', values: [] } : { field: p.field, op: exclude ? 'is_not' : 'is', values: [p.value] },
  );
  let filter: string;
  if (existing) {
    // keeping one value of a field makes any "is not" on that field pointless
    const kept = new Set(added.filter((c) => c.op === 'is').map((c) => c.field));
    const next = existing.filter((x) => !(kept.has(x.field) && (x.op === 'is_not' || x.op === 'is')));
    for (const c of added) {
      const same = next.findIndex((x) => x.field === c.field && (x.op === 'is' || x.op === 'is_not') && x.op === c.op);
      if (same >= 0 && c.op === 'is_not') next[same] = { ...next[same], values: [...new Set([...next[same].values, ...c.values])] };
      else if (same >= 0) next[same] = c;
      else if (!next.some((x) => clauseKey(x) === clauseKey(c))) next.push(c);
    }
    filter = formatFilter(next);
  } else filter = andFilters(q.filter ?? '', formatFilter(added));
  const out: Query = { ...q, filter };
  if (!exclude) {
    const kept = (q.group_by ?? []).filter((g) => !pairs.some((p) => p.field === g));
    if (kept.length) out.group_by = kept;
    else delete out.group_by;
  }
  return out;
}

const samePer = (a: MeasureTerm['per'], b: MeasureTerm['per']) => JSON.stringify(a ?? null) === JSON.stringify(b ?? null);

export function SentenceBuilder({ vocab, value, onChange, viz, display, onViz, variables, resolve, result, onAdvanced, suggestions = true }: SentenceBuilderProps) {
  const d = useMemo<Described>(() => describe(vocab, value), [vocab, value]);
  const s = d.sentence;
  const datasets = useMemo(() => queryDatasets(value), [value]);
  const range = useTime((t) => t.range);
  const setRange = useTime((t) => t.setRange);
  const [textMode, setTextMode] = useState(false);
  const [copied, setCopied] = useState(false);

  const resolved = useMemo(() => (resolve ? resolve(value) : value), [resolve, value]);
  const sugg = useSplitSuggestions(vocab, resolved, suggestions);

  const fields = useMemo(() => filterFields(vocab, datasets), [vocab, datasets]);
  const splits = useMemo(() => splitFields(vocab, value), [vocab, value]);
  const textDs = datasets.length === 1 ? vocab.schema.datasets.find((x) => x.name === datasets[0]) : undefined;
  const textLabel = textDs?.text_field ? fieldLabel(vocab, datasets, '') : null;

  /** Drop filters and splits on fields the new measure's dataset does not have. */
  const fit = (next: Sentence): Sentence => {
    const ds = [...new Set(next.terms.flatMap((t) => [thingOf(vocab, t.sel.thing)?.dataset, t.per ? thingOf(vocab, t.per.sel.thing)?.dataset : undefined]).filter((x): x is string => !!x))];
    const ok = new Set(filterFields(vocab, ds).map((f) => f.name));
    const json = ds.length === 1 ? vocab.schema.datasets.find((x) => x.name === ds[0])?.json_field : null;
    const has = (f: string) => ok.has(f) || (!!json && f.startsWith(`${json}.`)) || /^\$/.test(f);
    const hasText = ds.length === 1 && !!vocab.schema.datasets.find((x) => x.name === ds[0])?.text_field;
    const filters = next.filters ? next.filters.filter((c) => (c.op === 'text' ? hasText : has(c.field))) : null;
    return { ...next, filters, filterText: filters ? formatFilter(filters) : next.filterText, splitBy: next.splitBy.filter(has) };
  };

  const commit = (next: Sentence, termsChanged = false) => {
    const fitted = termsChanged ? fit(next) : next;
    const q = applySentence(vocab, value, fitted, d);
    onChange(q, termsChanged ? displayOf(vocab, fitted) : undefined);
    const need = fitViz(viz, q);
    if (need) onViz(vizOption(need, display));
  };

  const setFilters = (filters: Clause[]) => commit({ ...s, filters, filterText: formatFilter(filters) });
  const setTerms = (terms: MeasureTerm[]) => commit({ ...s, terms }, true);

  // ---- measure lists
  const measureOptions = useMemo<PickOption[]>(() => {
    const out: PickOption[] = [];
    for (const g of MEASURE_GROUPS) {
      for (const t of vocab.things) if (t.group === g) out.push({ id: `t:${t.id}`, label: t.label, group: g, hint: t.hint, keywords: t.keywords });
      for (const n of vocab.named) if (n.group === g) out.push({ id: `n:${n.id}`, label: n.label, group: g, hint: n.hint, keywords: n.keywords });
    }
    return out;
  }, [vocab]);
  const divisorOptions = useMemo<PickOption[]>(
    () => vocab.things.filter((t) => !t.scale && t.kind !== 'value').map((t) => ({ id: `t:${t.id}`, label: t.label, group: t.group, hint: t.hint, keywords: t.keywords })),
    [vocab],
  );
  const eventFreeText = (q: string): PickOption | null =>
    vocab.schema.datasets.some((x) => x.name === 'events') && /^[\w.\-:]{2,}$/.test(q) ? { id: `t:event:${q}`, label: `events named “${q}”`, hint: 'not seen yet' } : null;

  const termFor = (o: PickOption, old?: MeasureTerm): MeasureTerm | null => {
    if (o.id.startsWith('n:')) return vocab.named.find((n) => `n:${n.id}` === o.id)?.term ?? null;
    const t = thingOf(vocab, o.id.slice(2));
    if (!t) return null;
    const sel: MeasureSel = { thing: t.id };
    const was = old ? thingOf(vocab, old.sel.thing) : undefined;
    // keep "the 95th percentile" / "visitors with" when the new thing can be asked the same way
    if (old?.sel.how && was && was.kind === t.kind && howChoices(vocab, t).some((c) => c.how.agg === old.sel.how!.agg && (c.how.field ?? '') === (old.sel.how!.field ?? ''))) sel.how = old.sel.how;
    const term: MeasureTerm = { sel };
    if (old?.per && !t.scale) term.per = old.per;
    return term;
  };

  const pickMeasure = (i: number, o: PickOption) => {
    const term = termFor(o, s.terms[i]);
    if (!term) return;
    setTerms(d.ok ? s.terms.map((t, j) => (j === i ? term : t)) : [term]);
  };

  const guessScale = (num: Thing | undefined, sel: MeasureSel): 1 | 100 => (num?.kind === 'rows' && (sel.how ?? defaultHow(num))?.agg === 'count' ? 100 : 1);

  // ---- chart types
  const suggestedViz = suggestViz(s);
  const vizId = vizIdOf(viz, display);
  const hasCountry = splits.some((f) => f.name === 'country') || s.splitBy.includes('country');
  const vizOptions: PickOption[] = VIZ_OPTIONS.filter((v) => v.id !== 'map' || hasCountry).map((v) => ({
    id: v.id, label: v.label, group: v.group, keywords: v.keywords, selected: v.id === vizId, badge: suggestedViz.includes(v.id) ? 'fits' : undefined,
  }));
  const pickViz = (o: PickOption) => {
    const opt = VIZ_OPTIONS.find((v) => v.id === o.id);
    if (!opt) return;
    const needsSplit = opt.type === 'toplist' || opt.type === 'pie' || opt.type === 'table';
    if (needsSplit && !s.splitBy.length) {
      // a ranked list needs something to rank: take the most telling split
      const best = sugg.items[0]?.field.name ?? splits[0]?.name;
      if (best) onChange(applySentence(vocab, value, { ...s, splitBy: [best] }, d));
    }
    onViz(opt);
  };

  const splitOptions = (current?: string): PickOption[] =>
    splits.filter((f) => f.name === current || !s.splitBy.includes(f.name)).map((f) => ({ id: f.name, label: f.label, hint: f.json ? 'property' : undefined, keywords: [f.name], selected: f.name === current }));
  const jsonPrefix = textDs?.json_field ?? vocab.schema.datasets.find((x) => x.name === datasets[0])?.json_field;
  const splitFree = (q: string): PickOption | null => (datasets.length === 1 && jsonPrefix && /^[\w.\-]+$/.test(q) ? { id: q.startsWith(`${jsonPrefix}.`) ? q : `${jsonPrefix}.${q}`, label: `property “${q.replace(`${jsonPrefix}.`, '')}”`, hint: 'not seen yet' } : null);

  const limitOptions: PickOption[] = [
    ...[5, 10, 20, 50, 100].map((n) => ({ id: `desc:${n}`, label: `the top ${n}` })),
    ...[5, 10].map((n) => ({ id: `asc:${n}`, label: `the bottom ${n}` })),
  ];
  const limitLabel = `the ${s.order === 'asc' ? 'bottom' : 'top'} ${s.limit ?? (value.shape === 'table' ? 50 : 10)}`;

  const timeOptions: PickOption[] = RANGE_PRESETS.map((p) => ({ id: p, label: rangeWords(p), keywords: [p], selected: p === range }));

  const copyFilter = () => {
    void navigator.clipboard?.writeText(s.filterText).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  };

  const canCompare = viz !== 'pie' && viz !== 'geomap';

  return (
    <div className="sb" data-sb-root="">
      <div className="sb__line" role="group" aria-label="Your question">
        <span className="sb__word">Show</span>

        {!d.ok && (
          <PickToken
            ariaLabel="Measure: a custom calculation. Pick a measure to replace it"
            options={measureOptions}
            onPick={(o) => pickMeasure(0, o)}
            placeholder="Replace with…"
            className="sb-token--custom"
            title="Built in Advanced. Picking a measure here replaces it."
          >
            a custom calculation
          </PickToken>
        )}

        {d.ok &&
          s.terms.map((term, i) => {
            const w = selWords(vocab, term.sel);
            const thing = thingOf(vocab, term.sel.thing);
            const hows = thing ? howChoices(vocab, thing) : [];
            const cur = term.sel.how ?? (thing ? defaultHow(thing) : undefined);
            const per = term.per;
            const perThing = per ? thingOf(vocab, per.sel.thing) : undefined;
            return (
              <span className="sb__term" key={i}>
                {i > 0 && <span className="sb__word">and</span>}
                {w.choosable && hows.length > 1 ? (
                  <PickToken
                    ariaLabel={`How to measure: ${w.how}`}
                    options={hows.map((c) => ({ id: JSON.stringify(c.how), label: c.label, group: c.group || undefined, selected: c.how.agg === cur?.agg && (c.how.field ?? '') === (cur?.field ?? '') }))}
                    onPick={(o) => setTerms(s.terms.map((t, j) => (j === i ? { sel: { ...t.sel, how: JSON.parse(o.id) }, per: t.per } : t)))}
                    placeholder="Count, average, percentile…"
                    className="sb-token--how"
                  >
                    {w.how}
                  </PickToken>
                ) : (
                  w.how && <span className="sb__word">{w.how}</span>
                )}
                <PickToken
                  ariaLabel={`Measure: ${w.what}`}
                  options={measureOptions.map((o) => ({ ...o, selected: o.id === `t:${term.sel.thing}` }))}
                  onPick={(o) => pickMeasure(i, o)}
                  placeholder="What do you want to see?"
                  freeText={eventFreeText}
                  onRemove={s.terms.length > 1 ? () => setTerms(s.terms.filter((_, j) => j !== i)) : undefined}
                  removeLabel={`Remove ${w.what}`}
                  className="sb-token--what"
                >
                  {w.what}
                </PickToken>
                {per && (
                  <>
                    <PickToken
                      ariaLabel={`Divided by: ${per.scale === 100 ? 'per 100' : 'per'}`}
                      options={[
                        { id: '100', label: 'per 100', hint: 'a percentage', selected: per.scale === 100 },
                        { id: '1', label: 'per', hint: 'a plain ratio', selected: per.scale === 1 },
                      ]}
                      onPick={(o) => setTerms(s.terms.map((t, j) => (j === i ? { sel: t.sel, per: { ...per, scale: o.id === '100' ? 100 : 1 } } : t)))}
                      className="sb-token--how"
                    >
                      {per.scale === 100 ? 'per 100' : 'per'}
                    </PickToken>
                    <PickToken
                      ariaLabel={`Divided by: ${perThing?.label ?? per.sel.thing}`}
                      options={divisorOptions.map((o) => ({ ...o, selected: o.id === `t:${per.sel.thing}` }))}
                      onPick={(o) => setTerms(s.terms.map((t, j) => (j === i ? { sel: t.sel, per: { sel: { thing: o.id.slice(2) }, scale: per.scale } } : t)))}
                      onRemove={() => setTerms(s.terms.map((t, j) => (j === i ? { sel: t.sel } : t)))}
                      removeLabel="Remove the division"
                      placeholder="Divide by…"
                      className="sb-token--what"
                    >
                      {perThing ? selWords(vocab, per.sel).what : per.sel.thing}
                    </PickToken>
                  </>
                )}
                {!per && thing && !thing.scale && i === s.terms.length - 1 && (
                  <PickToken
                    ghost
                    ariaLabel="Divide by another measure"
                    options={divisorOptions}
                    onPick={(o) => {
                      const sel: MeasureSel = { thing: o.id.slice(2) };
                      setTerms(s.terms.map((t, j) => (j === i ? { sel: t.sel, per: { sel, scale: guessScale(thing, t.sel) } } : t)));
                    }}
                    placeholder="Divide by…"
                    title="Turn this into a ratio, such as sign-ups per 100 visitors"
                  >
                    ÷ divided by
                  </PickToken>
                )}
              </span>
            );
          })}

        {d.ok && s.terms.length < MAX_TERMS && (
          <PickToken
            ghost
            ariaLabel="Add another measure to the same chart"
            options={measureOptions}
            onPick={(o) => {
              const term = termFor(o);
              if (term && !s.terms.some((t) => t.sel.thing === term.sel.thing && samePer(t.per, term.per) && JSON.stringify(t.sel.how ?? null) === JSON.stringify(term.sel.how ?? null))) setTerms([...s.terms, term]);
            }}
            placeholder="Add a measure…"
            freeText={eventFreeText}
            title="Put a second measure on the same chart"
          >
            + and
          </PickToken>
        )}

        {s.filters === null ? (
          <>
            <span className="sb__word">where</span>
            <span className="sb-token sb-token--removable sb-token--filter">
              <button type="button" data-sb-token="" className="sb-token__btn" aria-label="Filter: written as text. Edit" onClick={() => setTextMode(true)}>
                a filter written as text
              </button>
              <button type="button" className="sb-token__x" tabIndex={-1} aria-label="Remove the filter" onClick={() => setFilters([])}>×</button>
            </span>
          </>
        ) : (
          s.filters.map((c, i) => {
            const w = clauseWords(vocab, datasets, c);
            const text = `${w.field} ${w.op}${w.value ? ` ${w.value}` : ''}`;
            return (
              <span className="sb__term" key={`${clauseKey(c)}|${i}`}>
                <span className="sb__word">{i === 0 ? 'where' : 'and'}</span>
                <Token
                  ariaLabel={`Filter: ${text}`}
                  panelLabel="Edit filter"
                  panelClass="sb-pop--filter"
                  className="sb-token--filter"
                  onRemove={() => setFilters(s.filters!.filter((_, j) => j !== i))}
                  removeLabel={`Remove filter ${text}`}
                  panel={({ close }) => (
                    <FilterEditor
                      fields={fields}
                      initial={c}
                      textLabel={textLabel}
                      variables={variables}
                      onLeave={close}
                      onDone={(next) => {
                        setFilters(s.filters!.map((x, j) => (j === i ? next : x)));
                        close();
                      }}
                    />
                  )}
                >
                  <span className="sb-token__dim">{w.field} {w.op}</span>{w.value && <> {w.value}</>}
                </Token>
              </span>
            );
          })
        )}
        {s.filters !== null && (
          <Token
            ghost
            ariaLabel="Add a filter"
            panelLabel="Add a filter"
            panelClass="sb-pop--filter"
            panel={({ close, query }) => (
              <FilterEditor
                fields={fields}
                query={query}
                textLabel={textLabel}
                variables={variables}
                onLeave={close}
                onDone={(c) => {
                  setFilters([...(s.filters ?? []), c]);
                  close();
                }}
              />
            )}
          >
            + filter
          </Token>
        )}

        {s.splitBy.map((g, i) => (
          <span className="sb__term" key={g}>
            <span className="sb__word">{i > 0 ? 'and' : 'split by'}</span>
            <PickToken
              ariaLabel={`Split by: ${fieldLabel(vocab, datasets, g)}`}
              options={splitOptions(g)}
              onPick={(o) => commit({ ...s, splitBy: s.splitBy.map((x, j) => (j === i ? o.id : x)) })}
              onRemove={() => commit({ ...s, splitBy: s.splitBy.filter((_, j) => j !== i) })}
              removeLabel={`Remove split by ${fieldLabel(vocab, datasets, g)}`}
              freeText={splitFree}
              placeholder="Split by…"
              className="sb-token--split"
            >
              {fieldLabel(vocab, datasets, g)}
            </PickToken>
          </span>
        ))}
        {s.splitBy.length < MAX_SPLITS && viz !== 'geomap' && splits.length > 0 && (
          <PickToken
            ghost
            ariaLabel={s.splitBy.length ? 'Split by another field' : 'Split by a field'}
            options={splitOptions()}
            onPick={(o) => commit({ ...s, splitBy: [...s.splitBy, o.id] })}
            freeText={splitFree}
            placeholder="Split by…"
            empty="No field to split by"
          >
            {s.splitBy.length ? '+ and by' : '+ split by'}
          </PickToken>
        )}
        {s.splitBy.length > 0 && viz !== 'geomap' && (
          <span className="sb__term">
            <span className="sb__word">showing</span>
            <PickToken
              ariaLabel={`How many groups: ${limitLabel}`}
              options={limitOptions.map((o) => ({ ...o, selected: o.label === limitLabel }))}
              onPick={(o) => {
                const [order, n] = o.id.split(':');
                commit({ ...s, limit: Number(n), order: order === 'asc' ? 'asc' : undefined });
              }}
              className="sb-token--how"
            >
              {limitLabel}
            </PickToken>
          </span>
        )}

        <span className="sb__term">
          <span className="sb__word">over</span>
          <PickToken ariaLabel={`Time range: ${rangeWords(range)}`} options={timeOptions} onPick={(o) => setRange(o.id)} placeholder="Last…" className="sb-token--time">
            {rangeWords(range)}
          </PickToken>
        </span>

        <span className="sb__term">
          <span className="sb__word">as</span>
          <PickToken ariaLabel={`Chart type: ${VIZ_OPTIONS.find((v) => v.id === vizId)?.label ?? vizId}`} options={vizOptions} onPick={pickViz} placeholder="Chart type" className="sb-token--viz">
            {VIZ_OPTIONS.find((v) => v.id === vizId)?.label ?? vizId}
          </PickToken>
        </span>

        {canCompare && (
          <label className={`sb-check${s.compare ? ' is-on' : ''}`}>
            <input type="checkbox" data-sb-token="" checked={s.compare} onChange={(e) => commit({ ...s, compare: e.target.checked })} />
            <span>compared with the previous period</span>
          </label>
        )}
      </div>

      {!d.ok && (
        <p className="sb__note" role="status">
          <Icon name="alert" size={13} />
          <span>
            This question uses {d.reasons.join(', ') || 'something'}. The sentence cannot show that part. It is kept exactly as it is: filters, split and chart type still work here
            {onAdvanced ? <>, and <button type="button" className="sb__link" onClick={onAdvanced}>Advanced</button> shows all of it.</> : '.'}
          </span>
        </p>
      )}
      {d.ok && d.reasons.length > 0 && (
        <p className="sb__note sb__note--quiet" role="status"><span>This question also has {d.reasons.join(', ')}, which only Advanced shows. It is kept.</span></p>
      )}

      {(s.filterText || textMode) && (
        <div className="sb__filtertext">
          <span className="sb__filterlabel">Filter text</span>
          {textMode ? (
            <>
              <FilterInput
                className="sb__filterinput"
                value={s.filterText}
                onChange={(v) => commit({ ...s, filters: parseFilter(v), filterText: v })}
                dataset={textDs ?? vocab.schema.datasets.find((x) => x.name === datasets[0]) ?? null}
                variables={variables}
                ariaLabel="Filter as text"
                autoFocus
                onSubmit={() => setTextMode(false)}
              />
              <button type="button" className="btn btn--sm" onClick={() => setTextMode(false)}>Done</button>
              {s.filters === null && s.filterText.trim() && <span className="sb__filterhint">Uses OR or grouping, so it stays as text.</span>}
            </>
          ) : (
            <>
              <code className="sb__filtercode" data-testid="filter-text">{s.filterText}</code>
              <button type="button" className="btn btn--sm btn--ghost" onClick={copyFilter} aria-label="Copy the filter text">
                <Icon name={copied ? 'check' : 'copy'} size={13} /> {copied ? 'Copied' : 'Copy'}
              </button>
              <button type="button" className="btn btn--sm btn--ghost" onClick={() => setTextMode(true)}>
                <Icon name="edit" size={13} /> Edit as text
              </button>
            </>
          )}
        </div>
      )}
      {!s.filterText && !textMode && (
        <button type="button" className="sb__textlink" onClick={() => setTextMode(true)}>Write a filter as text</button>
      )}

      {suggestions && (
        <SuggestionRows
          vocab={vocab}
          d={d}
          value={value}
          datasets={datasets}
          sugg={sugg}
          result={result}
          range={range}
          onSplit={(f) => commit({ ...s, splitBy: [...s.splitBy, f].slice(0, MAX_SPLITS) })}
          onNarrow={(pairs, exclude) => {
            const q = narrowQuery(value, pairs, exclude);
            onChange(q);
            const need = fitViz(viz, q);
            if (need) onViz(vizOption(need, display));
          }}
          onMeasure={(term) => setTerms([term])}
          onRange={setRange}
          onCompare={canCompare && !s.compare ? () => commit({ ...s, compare: true }) : undefined}
        />
      )}
    </div>
  );
}

interface SuggestionRowsProps {
  vocab: Vocabulary;
  d: Described;
  value: Query;
  datasets: string[];
  sugg: SplitSuggestions;
  result?: QueryResult;
  range: string | null;
  onSplit: (field: string) => void;
  onNarrow: (pairs: { field: string; value: string }[], exclude: boolean) => void;
  onMeasure: (term: MeasureTerm) => void;
  onRange: (range: string) => void;
  onCompare?: () => void;
}

const pct = (share: number) => `${share >= 0.1 ? Math.round(share * 100) : (share * 100).toFixed(1)}%`;

function SuggestionRows({ vocab, d, value, datasets, sugg, result, range, onSplit, onNarrow, onMeasure, onRange, onCompare }: SuggestionRowsProps) {
  const s = d.sentence;
  const splitChips = sugg.items.slice(0, 5);

  // Narrow to: the answer's own top rows when it is split, else the top value of the best splits.
  const narrow = useMemo(() => {
    const out: { key: string; label: string; hint?: string; pairs: { field: string; value: string }[] }[] = [];
    const groups = value.group_by ?? [];
    if (result && result.error === undefined && result.shape === 'table' && groups.length) {
      const gi = result.columns.map((c, i) => (c.kind === 'group' ? i : -1)).filter((i) => i >= 0);
      for (const row of result.rows.slice(0, 4)) {
        const pairs = gi.map((i) => ({ field: result.columns[i].name, value: row[i] === null ? '' : String(row[i]) }));
        if (pairs.some((p) => p.value === '')) continue;
        out.push({ key: pairs.map((p) => p.value).join('|'), label: pairs.map((p) => `${fieldLabel(vocab, datasets, p.field)} is ${valueLabel(p.field, p.value)}`).join(' and '), pairs });
      }
      return out.slice(0, 3);
    }
    if (groups.length) return out;
    for (const it of sugg.items.slice(0, 3)) {
      const top = it.top.find((t) => t.value !== '');
      if (!top) continue;
      out.push({ key: `${it.field.name}|${top.value}`, label: `${it.field.label} is ${valueLabel(it.field.name, top.value)}`, hint: top.share !== null ? pct(top.share) : undefined, pairs: [{ field: it.field.name, value: top.value }] });
    }
    return out;
  }, [result, value.group_by, sugg.items, vocab, datasets]);

  const related = useMemo(() => {
    const out: { key: string; label: string; run?: () => void; href?: string }[] = [];
    const first = d.ok ? s.terms[0] : undefined;
    const thing = first ? thingOf(vocab, first.sel.thing) : undefined;
    for (const id of thing?.related ?? []) {
      const n = vocab.named.find((x) => x.id === id);
      const t = n ? undefined : thingOf(vocab, id);
      const term: MeasureTerm | undefined = n ? n.term : t && vocab.things.some((x) => x.id === id) ? { sel: { thing: id } } : undefined;
      if (!term) continue;
      if (first && sameTerm(vocab, term, first)) continue;
      out.push({ key: `m:${id}`, label: cap(autoTermLabel(vocab, term)), run: () => onMeasure(term) });
    }
    const longer = range === null ? '24h' : (RANGE_PRESETS[RANGE_PRESETS.indexOf(range as (typeof RANGE_PRESETS)[number]) + 2] ?? (range === '90d' ? '30d' : '90d'));
    if (longer !== range) out.push({ key: `r:${longer}`, label: `The same over ${rangeWords(longer)}`, run: () => onRange(longer) });
    if (onCompare) out.push({ key: 'cmp', label: 'Compare with the previous period', run: onCompare });
    if (thing?.id.startsWith('event:') && first && !first.per) {
      const name = thing.id.slice(6);
      const spec = { steps: [{ label: 'Viewed a page', filter: 'name:pageview' }, { label: cap(thing.label), filter: thing.filter ?? `name:${name}` }], window_ms: 86_400_000, actor: 'visitor', filter: s.filters ? s.filterText : '', group_by: null };
      out.push({ key: 'funnel', label: `Funnel: page view → ${thing.label}`, href: `/funnels?q=${encodeURIComponent(JSON.stringify(spec))}` });
    }
    return out.slice(0, 5);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [d, vocab, range, !!onCompare]);

  if (!splitChips.length && !narrow.length && !related.length && !sugg.loading) return null;
  return (
    <div className="sb-sugg" aria-label="Suggestions">
      {(splitChips.length > 0 || sugg.loading) && (value.group_by?.length ?? 0) < MAX_SPLITS && (
        <div className="sb-sugg__row">
          <span className="sb-sugg__label">Split by…</span>
          {sugg.loading && !splitChips.length && <span className="sb-sugg__wait">looking for telling splits</span>}
          {splitChips.map((it) => {
            const tops = it.top.slice(0, 3).map((t) => `${valueLabel(it.field.name, t.value)}${t.share !== null ? ` ${pct(t.share)}` : ''}`).join(' · ');
            return (
              <button key={it.field.name} type="button" className="sb-chip" data-split={it.field.name} onClick={() => onSplit(it.field.name)} title={`Top values: ${tops}`}>
                {it.field.label}
                <span className="sb-chip__hint">{valueLabel(it.field.name, it.top[0].value)}{it.top[0].share !== null ? ` ${pct(it.top[0].share)}` : ' highest'}</span>
              </button>
            );
          })}
        </div>
      )}
      {narrow.length > 0 && (
        <div className="sb-sugg__row">
          <span className="sb-sugg__label">Narrow to…</span>
          {narrow.map((n) => (
            <button key={n.key} type="button" className="sb-chip" data-narrow={n.key} onClick={(e) => onNarrow(n.pairs, e.shiftKey)} title="Click to keep only this · Shift-click to leave it out">
              {n.label}
              {n.hint && <span className="sb-chip__hint">{n.hint}</span>}
            </button>
          ))}
          <span className="sb-sugg__tip">Shift-click leaves it out. Bars and table rows work the same way.</span>
        </div>
      )}
      {related.length > 0 && (
        <div className="sb-sugg__row">
          <span className="sb-sugg__label">Related questions</span>
          {related.map((r) =>
            r.href ? (
              <Link key={r.key} className="sb-chip sb-chip--link" to={r.href}>{r.label}</Link>
            ) : (
              <button key={r.key} type="button" className="sb-chip" onClick={r.run}>{r.label}</button>
            ),
          )}
        </div>
      )}
    </div>
  );
}
