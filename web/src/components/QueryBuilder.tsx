// Visual builder for one §3 Query, driven entirely by GET /api/schema.
// Used by the widget editor and by Explore; later analysis pages can reuse it as is.
import { useEffect, useId, useState } from 'react';
import { getValues } from '../api/client';
import type { Query, QueryFormula, QuerySeries, Schema, SchemaDataset } from '../api/types';
import { nextSeriesKey } from '../lib/widgets';
import { FilterInput } from './FilterInput';
import { Icon } from './Icon';
import { Segmented, Toggle } from './Overlay';

export interface QueryBuilderFeatures {
  /** Show the group-by control (off for scalars). */
  groupBy?: boolean;
  /** Show limit / order (only meaningful with a group-by). */
  limit?: boolean;
  /** Show "compare to previous period". */
  compare?: boolean;
  /** Group-by is fixed (e.g. a map is always by country). */
  lockedGroupBy?: string[];
}

export interface QueryBuilderProps {
  schema: Schema;
  value: Query;
  onChange: (q: Query) => void;
  features?: QueryBuilderFeatures;
  /** Template variable names, suggested in filters as `$name`. */
  variables?: string[];
}

const MAX_SERIES = 8;
const MAX_GROUP_BY = 3;
const NO_FIELD = new Set(['count', 'rate']);

const datasetOf = (schema: Schema, name: string): SchemaDataset | null =>
  schema.datasets.find((d) => d.name === name) ?? null;

/** Fields that make sense for an aggregation. */
function fieldsFor(ds: SchemaDataset | null, agg: string): string[] {
  if (!ds || NO_FIELD.has(agg)) return [];
  if (agg === 'uniq') return ds.fields.filter((f) => f.role === 'id' || f.role === 'dimension').map((f) => f.name);
  return ds.fields.filter((f) => f.role === 'measure' || f.type === 'number').map((f) => f.name);
}

/** A field's label for a suggestion list, when it says more than the key (`site` → Project). */
const fieldTitle = (ds: SchemaDataset | null, name: string): string | undefined => {
  const label = ds?.fields.find((f) => f.name === name)?.label;
  return label && label.toLowerCase() !== name.toLowerCase() ? label : undefined;
};

function clean<T extends object>(o: T): T {
  const out = { ...o } as Record<string, unknown>;
  for (const k of Object.keys(out)) if (out[k] === '' || out[k] === undefined) delete out[k];
  return out as T;
}

export function QueryBuilder({ schema, value, onChange, features = {}, variables }: QueryBuilderProps) {
  const { groupBy = true, limit = true, compare = true, lockedGroupBy } = features;
  const listId = useId();
  const [groupDraft, setGroupDraft] = useState('');

  const set = (patch: Partial<Query>) => onChange({ ...value, ...patch });
  const setSeries = (i: number, patch: Partial<QuerySeries>) =>
    set({ series: value.series.map((s, j) => (j === i ? clean({ ...s, ...patch }) : s)) });

  const changeAgg = (i: number, agg: string) => {
    const s = value.series[i];
    const ds = datasetOf(schema, s.dataset);
    const options = fieldsFor(ds, agg);
    let field = s.field;
    if (NO_FIELD.has(agg)) field = undefined;
    else if (agg === 'uniq') field = field && options.includes(field) ? field : undefined; // server defaults to default_uniq
    else if (!field || !options.includes(field)) field = options[0];
    setSeries(i, { agg, field });
  };

  const changeDataset = (i: number, dataset: string) => {
    const s = value.series[i];
    const ds = datasetOf(schema, dataset);
    const options = fieldsFor(ds, s.agg);
    const field = NO_FIELD.has(s.agg) ? undefined : s.field && options.includes(s.field) ? s.field : s.agg === 'uniq' ? undefined : options[0];
    setSeries(i, { dataset, field });
  };

  const addSeries = () => {
    const last = value.series[value.series.length - 1];
    set({ series: [...value.series, { key: nextSeriesKey(value.series), dataset: last?.dataset ?? schema.datasets[0]?.name ?? 'events', agg: 'count' }] });
  };

  const removeSeries = (i: number) => set({ series: value.series.filter((_, j) => j !== i) });

  const formulas = value.formulas ?? [];
  const setFormulas = (f: QueryFormula[]) => {
    const next: Query = { ...value, formulas: f };
    if (!f.length) {
      delete next.formulas;
      next.series = next.series.map(({ show: _show, ...s }) => s);
    }
    onChange(next);
  };

  // Group-by is shared by every series: offer the dimensions all used datasets have.
  const usedDatasets = [...new Set(value.series.map((s) => s.dataset))].map((n) => datasetOf(schema, n)).filter((d): d is SchemaDataset => !!d);
  const groupOptions = usedDatasets.length
    ? usedDatasets[0].fields
        .filter((f) => f.role === 'dimension' && f.type !== 'text')
        .map((f) => f.name)
        .filter((n) => usedDatasets.every((d) => d.fields.some((f) => f.name === n)))
    : [];
  const groups = value.group_by ?? [];
  const jsonHint = usedDatasets.length === 1 && usedDatasets[0].json_field ? `${usedDatasets[0].json_field}.key` : null;
  // Free-form keys (`props.area`) can be grouped by too: offer the ones the server knows.
  const jsonOf = usedDatasets.length === 1 && usedDatasets[0].json_field ? usedDatasets[0] : null;
  const jsonDataset = jsonOf?.name ?? '';
  const jsonField = jsonOf?.json_field ?? '';
  const [jsonKeys, setJsonKeys] = useState<string[]>([]);
  useEffect(() => {
    setJsonKeys([]);
    if (!groupBy || !jsonDataset || !jsonField) return;
    const ac = new AbortController();
    getValues({ dataset: jsonDataset, field: jsonField, limit: 50 }, ac.signal).then(
      (r) => !ac.signal.aborted && setJsonKeys((r.values ?? []).filter((v) => v.value !== null && v.value !== '').map((v) => `${jsonField}.${String(v.value)}`)),
      () => undefined,
    );
    return () => ac.abort();
  }, [groupBy, jsonDataset, jsonField]);
  const addGroup = (name: string) => {
    const n = name.trim();
    if (!n || groups.includes(n) || groups.length >= MAX_GROUP_BY) return;
    set({ group_by: [...groups, n] });
    setGroupDraft('');
  };

  const firstDataset = datasetOf(schema, value.series[0]?.dataset ?? '');

  return (
    <div className="qb">
      <div className="qb__series">
        {value.series.map((s, i) => {
          const ds = datasetOf(schema, s.dataset);
          const fields = fieldsFor(ds, s.agg);
          const needsField = !NO_FIELD.has(s.agg);
          return (
            <div className="qb__row" key={s.key}>
              <span className="qb__key" title={`Series ${s.key}: use this letter in formulas`}>{s.key}</span>
              <select className="select qb__agg" value={s.agg} aria-label={`Aggregation of series ${s.key}`} onChange={(e) => changeAgg(i, e.target.value)}>
                {schema.aggs.map((a) => <option key={a} value={a}>{a}</option>)}
                {!schema.aggs.includes(s.agg) && <option value={s.agg}>{s.agg}</option>}
              </select>
              {needsField ? (
                <>
                  <input
                    className="input input--mono qb__field"
                    list={`${listId}-f-${i}`}
                    value={s.field ?? ''}
                    placeholder={s.agg === 'uniq' ? (ds?.default_uniq ?? 'field') : 'field'}
                    aria-label={`Field of series ${s.key}`}
                    spellCheck={false}
                    onChange={(e) => setSeries(i, { field: e.target.value || undefined })}
                  />
                  <datalist id={`${listId}-f-${i}`}>
                    {fields.map((f) => <option key={f} value={f}>{fieldTitle(ds, f)}</option>)}
                  </datalist>
                </>
              ) : (
                <span className="qb__of">of rows</span>
              )}
              <span className="qb__word">from</span>
              <select className="select qb__dataset" value={s.dataset} aria-label={`Dataset of series ${s.key}`} onChange={(e) => changeDataset(i, e.target.value)} title={ds?.description}>
                {schema.datasets.map((d) => <option key={d.name} value={d.name}>{d.label || d.name}</option>)}
                {!ds && <option value={s.dataset}>{s.dataset}</option>}
              </select>
              <span className="qb__word">where</span>
              <FilterInput
                className="qb__filter"
                value={s.filter ?? ''}
                onChange={(v) => setSeries(i, { filter: v || undefined })}
                dataset={ds}
                variables={variables}
                placeholder="everything"
                ariaLabel={`Filter of series ${s.key}`}
              />
              <input
                className="input qb__label"
                value={s.label ?? ''}
                placeholder="Label"
                aria-label={`Label of series ${s.key}`}
                onChange={(e) => setSeries(i, { label: e.target.value || undefined })}
              />
              {formulas.length > 0 && (
                <label className="qb__show" title="Formulas replace the series in the output. Tick to draw this series as well.">
                  <input type="checkbox" checked={!!s.show} onChange={(e) => setSeries(i, { show: e.target.checked || undefined })} />
                  show
                </label>
              )}
              <button type="button" className="iconbtn" onClick={() => removeSeries(i)} disabled={value.series.length <= 1} aria-label={`Remove series ${s.key}`} title="Remove series">
                <Icon name="x" size={14} />
              </button>
            </div>
          );
        })}

        {formulas.map((f, i) => (
          <div className="qb__row qb__row--formula" key={`f${i}`}>
            <span className="qb__key qb__key--f" title="Formula output key">f{i}</span>
            <input
              className="input input--mono qb__expr"
              value={f.expr}
              placeholder="e.g. b / a * 100"
              aria-label={`Formula ${i + 1}`}
              spellCheck={false}
              onChange={(e) => setFormulas(formulas.map((x, j) => (j === i ? { ...x, expr: e.target.value } : x)))}
            />
            <input
              className="input qb__label"
              value={f.label ?? ''}
              placeholder="Label"
              aria-label={`Label of formula ${i + 1}`}
              onChange={(e) => setFormulas(formulas.map((x, j) => (j === i ? clean({ ...x, label: e.target.value }) : x)))}
            />
            <button type="button" className="iconbtn" onClick={() => setFormulas(formulas.filter((_, j) => j !== i))} aria-label={`Remove formula ${i + 1}`} title="Remove formula">
              <Icon name="x" size={14} />
            </button>
          </div>
        ))}

        <div className="qb__add">
          <button type="button" className="btn btn--sm btn--ghost" onClick={addSeries} disabled={value.series.length >= MAX_SERIES}>
            <Icon name="plus" size={13} /> Series
          </button>
          <button type="button" className="btn btn--sm btn--ghost" onClick={() => setFormulas([...formulas, { expr: value.series.length > 1 ? `${value.series[1].key} / ${value.series[0].key}` : value.series[0]?.key ?? 'a' }])}>
            <Icon name="plus" size={13} /> Formula
          </button>
          <span className="qb__hint">
            Formulas use series letters with + − × ÷ and parentheses, e.g. <code>b / a</code>.
          </span>
        </div>
      </div>

      <div className="qb__opts">
        <div className="qb__opt qb__opt--grow">
          <span className="qb__optlabel">Filter all series</span>
          <FilterInput
            value={value.filter ?? ''}
            onChange={(v) => set({ filter: v || undefined })}
            dataset={firstDataset}
            variables={variables}
            placeholder={variables?.length ? `e.g. project:$${variables[0]}` : 'ANDed onto every series'}
            ariaLabel="Filter applied to all series"
          />
        </div>

        {groupBy && (
          <div className="qb__opt qb__opt--grow">
            <span className="qb__optlabel">Group by{lockedGroupBy ? '' : ` (up to ${MAX_GROUP_BY})`}</span>
            <div className="chips">
              {(lockedGroupBy ?? groups).map((g) => (
                <span className="chip" key={g}>
                  {g}
                  {!lockedGroupBy && (
                    <button type="button" aria-label={`Remove ${g}`} onClick={() => set({ group_by: groups.filter((x) => x !== g) })}>×</button>
                  )}
                </span>
              ))}
              {!lockedGroupBy && groups.length < MAX_GROUP_BY && (
                <>
                  <input
                    className="chips__input input--mono"
                    list={`${listId}-g`}
                    value={groupDraft}
                    placeholder={groups.length ? 'add…' : jsonHint ? `field or ${jsonHint}` : 'field'}
                    aria-label="Add a group-by field"
                    spellCheck={false}
                    onChange={(e) => {
                      const v = e.target.value;
                      // Picking from the datalist commits immediately (unless it could still be the start of a longer name).
                      const all = [...groupOptions, ...jsonKeys];
                      if (all.includes(v) && !all.some((o) => o !== v && o.startsWith(v))) addGroup(v);
                      else setGroupDraft(v);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === 'Enter' || e.key === ',') {
                        e.preventDefault();
                        addGroup(groupDraft);
                      } else if (e.key === 'Backspace' && !groupDraft && groups.length) {
                        set({ group_by: groups.slice(0, -1) });
                      }
                    }}
                    onBlur={() => groupDraft && addGroup(groupDraft)}
                  />
                  <datalist id={`${listId}-g`}>
                    {[...groupOptions, ...jsonKeys].filter((g) => !groups.includes(g)).map((g) => <option key={g} value={g}>{fieldTitle(usedDatasets[0] ?? null, g)}</option>)}
                  </datalist>
                </>
              )}
            </div>
          </div>
        )}

        {limit && (
          <>
            <div className="qb__opt">
              <span className="qb__optlabel">Limit</span>
              <input
                className="input input--mono qb__num"
                type="number"
                min={1}
                max={1000}
                value={value.limit ?? ''}
                placeholder={value.shape === 'table' ? '50' : '10'}
                aria-label="Maximum number of groups"
                onChange={(e) => {
                  const n = Math.round(Number(e.target.value));
                  set({ limit: e.target.value === '' || !Number.isFinite(n) ? undefined : Math.max(1, Math.min(1000, n)) });
                }}
              />
            </div>
            <div className="qb__opt">
              <span className="qb__optlabel">Order</span>
              <Segmented
                size="sm"
                ariaLabel="Order"
                value={value.order ?? 'desc'}
                options={[{ value: 'desc', label: 'Top' }, { value: 'asc', label: 'Bottom' }]}
                onChange={(o) => set({ order: o === 'desc' ? undefined : o })}
              />
            </div>
          </>
        )}

        {compare && (
          <div className="qb__opt">
            <span className="qb__optlabel">Compare</span>
            <Toggle checked={value.compare === 'previous'} onChange={(on) => set({ compare: on ? 'previous' : undefined })} label="Previous period" />
          </div>
        )}
      </div>
    </div>
  );
}
