// "Split by…" suggestions: ask for the top values of a few candidate dimensions in ONE batched
// /api/query and keep the splits that say something — not dominated by a single value.
import { useEffect, useMemo, useState } from 'react';
import { postQuery, tzOffsetMin } from '../../api/client';
import type { Query, QueryResult } from '../../api/types';
import { parseFilter } from '../../lib/filterLang';
import { isAdditive, splitFields, type FieldChoice, type Vocabulary } from '../../lib/measures';
import { useTime } from '../../store/time';

export interface SplitSuggestion {
  field: FieldChoice;
  score: number;
  /** Top values, largest first; `share` is of the total when the measure adds up. */
  top: { value: string; amount: number; share: number | null }[];
}

export interface SplitSuggestions {
  items: SplitSuggestion[];
  loading: boolean;
  /** Server time of the one batch, and how many candidate queries it held. */
  ms: number | null;
  asked: number;
}

const MAX_CANDIDATES = 8;
/**
 * Which candidates to try first when a dataset has more dimensions than one batch should ask
 * about. Only an order of preference: the candidates themselves come from the schema, and
 * fields not named here follow in schema order.
 */
const PREFER = ['country', 'device', 'source', 'channel', 'service', 'route', 'status_class', 'level', 'host', 'monitor', 'browser', 'path', 'entry_path', 'os', 'name', 'method', 'kind', 'city', 'referrer_host'];
const rank = (name: string): number => {
  const i = PREFER.indexOf(name);
  return i < 0 ? PREFER.length : i;
};
const TOP_N = 6;
const IDLE: SplitSuggestions = { items: [], loading: false, ms: null, asked: 0 };

function score(table: Extract<QueryResult, { shape: 'table' }>, total: number | null, additive: boolean): Omit<SplitSuggestion, 'field'> | null {
  const vi = table.columns.findIndex((c) => c.kind === 'value');
  const every = table.rows
    .map((r) => ({ value: r[0] === null ? '' : String(r[0]), amount: typeof r[vi] === 'number' ? (r[vi] as number) : NaN }))
    .filter((r) => Number.isFinite(r.amount));
  // Rows without a value ("no referrer", "not signed in") are not a group worth naming.
  const rows = every.filter((r) => r.value !== '').slice(0, TOP_N);
  if (rows.length < 2) return null;
  // The list was cut off: a field with very many values makes a less readable split.
  const crowded = table.rows.length > TOP_N ? 0.6 : 1;
  if (additive) {
    const sum = rows.reduce((a, r) => a + r.amount, 0);
    const all = every.reduce((a, r) => a + r.amount, 0);
    const whole = total && total >= all * 0.5 ? Math.max(total, all) : all;
    if (!(whole > 0)) return null;
    const share = rows[0].amount / whole;
    // one value holding nearly everything is not a split worth looking at
    if (share > 0.8) return null;
    const coverage = Math.min(1, sum / whole);
    return { score: coverage * (1 - share) * crowded, top: rows.map((r) => ({ ...r, share: r.amount / whole })) };
  }
  const amounts = rows.map((r) => r.amount);
  const hi = Math.max(...amounts.map(Math.abs));
  if (!(hi > 0)) return null;
  const spread = (Math.max(...amounts) - Math.min(...amounts)) / hi;
  if (spread < 0.15) return null;
  return { score: Math.min(1, spread) * 0.6 * crowded, top: rows.map((r) => ({ ...r, share: null })) };
}

/** `query` must already have its template variables substituted. */
export function useSplitSuggestions(vocab: Vocabulary | null, query: Query | null, enabled: boolean): SplitSuggestions {
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  // The question without its split: suggestions do not change when only the split does.
  const base = useMemo(() => (query ? JSON.stringify({ series: query.series.map(({ label: _l, show: _s, ...s }) => s), formulas: query.formulas?.map((f) => f.expr), filter: query.filter ?? '' }) : ''), [query]);
  const split = (query?.group_by ?? []).join(',');
  const key = `${base}|${range ?? `${absFrom}-${absTo}`}`;
  const [state, setState] = useState<SplitSuggestions & { key: string }>({ ...IDLE, key: '' });

  useEffect(() => {
    if (!enabled || !vocab || !query || !query.series.length) return;
    const filtered = new Set((parseFilter(query.filter) ?? []).filter((c) => c.op === 'is' && c.values.length === 1).map((c) => c.field));
    const all = splitFields(vocab, query).filter((f) => !filtered.has(f.name));
    const plain = all.filter((f) => !f.json).map((f, i) => ({ f, i })).sort((a, b) => rank(a.f.name) - rank(b.f.name) || a.i - b.i).map((x) => x.f);
    const candidates = [...plain.slice(0, MAX_CANDIDATES - 1), ...all.filter((f) => f.json).slice(0, 1), ...plain.slice(MAX_CANDIDATES - 1)].slice(0, MAX_CANDIDATES);
    if (!candidates.length) {
      setState({ ...IDLE, key });
      return;
    }
    const ac = new AbortController();
    const timer = window.setTimeout(() => {
      setState((s) => ({ ...s, loading: true }));
      const { from, to } = useTime.getState();
      const core = { series: query.series.map((s) => ({ ...s })), formulas: query.formulas, filter: query.filter };
      const queries: Query[] = [
        { ...core, id: '~total', shape: 'scalar' },
        ...candidates.map((f): Query => ({ ...core, id: `~by:${f.name}`, shape: 'table', group_by: [f.name], limit: TOP_N + 1 })),
      ];
      postQuery({ from, to, tz_offset_min: tzOffsetMin(), queries }, ac.signal).then(
        (res) => {
          if (ac.signal.aborted) return;
          const byId = new Map(res.results.map((r) => [r.id, r]));
          const t = byId.get('~total');
          const total = t && t.error === undefined && t.shape === 'scalar' ? (t.values[0]?.value ?? null) : null;
          const additive = isAdditive(query);
          const items: SplitSuggestion[] = [];
          for (const f of candidates) {
            const r = byId.get(`~by:${f.name}`);
            if (!r || r.error !== undefined || r.shape !== 'table') continue;
            const s = score(r, total, additive);
            if (s) items.push({ field: f, ...s });
          }
          items.sort((a, b) => b.score - a.score);
          setState({ items, loading: false, ms: res.ms, asked: queries.length, key });
        },
        () => !ac.signal.aborted && setState({ ...IDLE, key }),
      );
    }, 450);
    return () => {
      clearTimeout(timer);
      ac.abort();
    };
    // `split` is left out on purpose: see `base`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [key, enabled, vocab]);

  return useMemo(() => {
    const used = new Set(split ? split.split(',') : []);
    const fresh = state.key === key;
    return { items: fresh ? state.items.filter((i) => !used.has(i.field.name)) : [], loading: state.loading || (enabled && !fresh && !!query), ms: fresh ? state.ms : null, asked: fresh ? state.asked : 0 };
  }, [state, key, split, enabled, query]);
}
