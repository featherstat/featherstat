// What the chosen project (or, with all projects, the server) holds: event names, metric names,
// free-form keys and row counts. Fetched once per project / source and shared (a handful of
// small requests), refreshed after a few minutes.
import { useEffect, useMemo, useState } from 'react';
import { getHealth, getRequestScope, getValues } from '../api/client';
import type { Schema } from '../api/types';
import { useScopeKey } from '../store/scope';
import { useSchema } from './hooks';
import { buildVocabulary, EMPTY_CATALOG, type CatalogData, type Vocabulary } from './measures';

export interface Catalog extends CatalogData {
  /** Rows stored per dataset, from /api/health; null until known. */
  rows: Record<string, number> | null;
  loaded: boolean;
}

const EMPTY: Catalog = { ...EMPTY_CATALOG, rows: null, loaded: false };
const TTL_MS = 5 * 60_000;

let cache: Catalog = EMPTY;
let loadedAt = 0;
/** The scope `cache` was read for, and the one `flight` is reading. */
let cacheScope = '';
let flight: Promise<Catalog> | null = null;
let flightScope = '';
const scopeNow = (): string => {
  const s = getRequestScope();
  return `${s.project ?? ''}|${s.source ?? ''}`;
};
const listeners = new Set<(c: Catalog) => void>();

const names = (ds: string, field: string, limit: number): Promise<string[]> =>
  getValues({ dataset: ds, field, limit }).then(
    (r) => (r.values ?? []).filter((v) => v.value !== null && v.value !== '').map((v) => String(v.value)),
    () => [],
  );

async function load(schema: Schema): Promise<Catalog> {
  const has = (ds: string, field: string) => schema.datasets.some((d) => d.name === ds && d.fields.some((f) => f.name === field));
  const json = schema.datasets.filter((d) => d.json_field);
  const [events, metrics, health, ...keys] = await Promise.all([
    has('events', 'name') ? names('events', 'name', 200) : Promise.resolve([]),
    has('metrics', 'name') ? names('metrics', 'name', 300) : Promise.resolve([]),
    getHealth().then((h) => h.rows ?? null, () => null),
    ...json.map((d) => names(d.name, d.json_field!, 50).then((ks) => ks.map((k) => `${d.json_field}.${k}`))),
  ]);
  return { events, metrics, rows: health, keys: Object.fromEntries(json.map((d, i) => [d.name, keys[i]])), loaded: true };
}

export function refreshCatalog(schema: Schema): Promise<Catalog> {
  const scope = scopeNow();
  if (flight && flightScope === scope) return flight;
  flightScope = scope;
  const mine: Promise<Catalog> = load(schema)
    .then((c) => {
      // the project was switched while this was on its way: the newer request decides
      if (scopeNow() !== scope) return c;
      cache = c;
      cacheScope = scope;
      loadedAt = Date.now();
      listeners.forEach((fn) => fn(c));
      return c;
    })
    .finally(() => {
      if (flight === mine) flight = null;
    });
  flight = mine;
  return mine;
}

export function useCatalog(): Catalog {
  const { schema } = useSchema();
  const scopeKey = useScopeKey();
  const [cat, setCat] = useState(cache);
  useEffect(() => {
    listeners.add(setCat);
    setCat(cache);
    if (schema && (!cache.loaded || cacheScope !== scopeKey || Date.now() - loadedAt > TTL_MS)) void refreshCatalog(schema);
    return () => {
      listeners.delete(setCat);
    };
  }, [schema, scopeKey]);
  return cat;
}

/** The measure vocabulary for this installation; null until the schema is known. */
export function useVocabulary(): { vocab: Vocabulary | null; catalog: Catalog; schemaError: string | null; reload: () => void } {
  const { schema, error, reload } = useSchema();
  const catalog = useCatalog();
  const vocab = useMemo(() => (schema ? buildVocabulary(schema, catalog) : null), [schema, catalog]);
  return { vocab, catalog, schemaError: error, reload };
}

/** True when nothing but the server's own metrics has been stored. */
export function isEmptyInstall(c: Catalog): boolean {
  if (!c.loaded || !c.rows) return false;
  const others = Object.entries(c.rows).filter(([k]) => k !== 'metrics').reduce((a, [, n]) => a + n, 0);
  return others === 0 && c.metrics.every((m) => m.startsWith('featherstat.'));
}
