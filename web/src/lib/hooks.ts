// Data hooks shared by every page.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { ApiError, getSchema, postQuery, tzOffsetMin } from '../api/client';
import type { Interval, Query, QueryResult, Schema } from '../api/types';
import { useScopeKey } from '../store/scope';
import { useTime } from '../store/time';
import { useUi } from '../store/ui';

export const errorMessage = (e: unknown): string =>
  e instanceof Error ? e.message : typeof e === 'string' ? e : 'Something went wrong';

const isAbort = (e: unknown) => e instanceof DOMException && e.name === 'AbortError';

// ------------------------------------------------------------------ schema

let schemaCache: Schema | null = null;
let schemaPromise: Promise<Schema> | null = null;

export interface SchemaState {
  schema: Schema | null;
  error: string | null;
  loading: boolean;
  reload: () => void;
}

/** `GET /api/schema`, fetched once and shared. */
export function useSchema(): SchemaState {
  const [schema, setSchema] = useState<Schema | null>(schemaCache);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  useEffect(() => {
    if (schemaCache) {
      setSchema(schemaCache);
      return;
    }
    let alive = true;
    schemaPromise ??= getSchema().then(
      (s) => (schemaCache = s),
      (e) => {
        schemaPromise = null;
        throw e;
      },
    );
    schemaPromise.then(
      (s) => alive && (setSchema(s), setError(null)),
      (e) => alive && setError(errorMessage(e)),
    );
    return () => {
      alive = false;
    };
  }, [nonce]);
  return { schema, error, loading: !schema && !error, reload: useCallback(() => setNonce((n) => n + 1), []) };
}

// ------------------------------------------------------------------ generic

export interface AsyncState<T> {
  data: T | null;
  error: string | null;
  loading: boolean;
  reload: () => void;
}

/** Run `fn` when `deps` change; keeps the previous data while reloading. A request that takes
 *  the project / source scope lists `useScopeKey()` in `deps` (see `useScoped`). */
export function useAsync<T>(fn: (signal: AbortSignal) => Promise<T>, deps: unknown[]): AsyncState<T> {
  const [state, setState] = useState<{ data: T | null; error: string | null; loading: boolean }>({
    data: null,
    error: null,
    loading: true,
  });
  const [nonce, setNonce] = useState(0);
  const fnRef = useRef(fn);
  fnRef.current = fn;
  useEffect(() => {
    const ac = new AbortController();
    setState((s) => ({ ...s, loading: true }));
    fnRef.current(ac.signal).then(
      (data) => !ac.signal.aborted && setState({ data, error: null, loading: false }),
      (e) => !ac.signal.aborted && !isAbort(e) && setState((s) => ({ data: s.data, error: errorMessage(e), loading: false })),
    );
    return () => ac.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [...deps, nonce]);
  return { ...state, reload: useCallback(() => setNonce((n) => n + 1), []) };
}

/** `useAsync` for a request that is about the chosen project / source: runs again when that changes. */
export function useScoped<T>(fn: (signal: AbortSignal) => Promise<T>, deps: unknown[]): AsyncState<T> {
  const scopeKey = useScopeKey();
  return useAsync(fn, [...deps, scopeKey]);
}

/**
 * Poll `fn` every `intervalMs`. Never overlaps (the next call is scheduled when the
 * previous one settles) and stops while the tab is hidden.
 */
export function usePoll<T>(fn: (signal: AbortSignal) => Promise<T>, intervalMs: number, deps: unknown[] = []): AsyncState<T> {
  // asks again at once when the project / source in the top bar changes
  const scopeKey = useScopeKey();
  const [state, setState] = useState<{ data: T | null; error: string | null; loading: boolean }>({
    data: null,
    error: null,
    loading: true,
  });
  const [nonce, setNonce] = useState(0);
  const fnRef = useRef(fn);
  fnRef.current = fn;
  useEffect(() => {
    const ac = new AbortController();
    let timer: number | null = null;
    let running = false;
    const run = async () => {
      if (running || ac.signal.aborted || document.hidden) return;
      running = true;
      try {
        const data = await fnRef.current(ac.signal);
        if (!ac.signal.aborted) setState({ data, error: null, loading: false });
      } catch (e) {
        if (!ac.signal.aborted && !isAbort(e)) setState((s) => ({ data: s.data, error: errorMessage(e), loading: false }));
      }
      running = false;
      if (!ac.signal.aborted && intervalMs > 0) timer = window.setTimeout(run, intervalMs);
    };
    const onVis = () => {
      if (document.hidden) return;
      if (timer !== null) clearTimeout(timer);
      void run();
    };
    document.addEventListener('visibilitychange', onVis);
    void run();
    return () => {
      ac.abort();
      if (timer !== null) clearTimeout(timer);
      document.removeEventListener('visibilitychange', onVis);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [intervalMs, nonce, scopeKey, ...deps]);
  return { ...state, reload: useCallback(() => setNonce((n) => n + 1), []) };
}

export interface TickState<T> extends AsyncState<T> {
  /** True while `data` still answers an earlier question (earlier `deps`), not the current one. */
  stale: boolean;
}

/**
 * Run `fn` on every global time tick (range change or live refresh) without overlapping.
 * Keeps the previous answer — flagged `stale` — while a changed question (`deps`) is being answered.
 */
export function useOnTick<T>(fn: (win: { from: number; to: number }, signal: AbortSignal) => Promise<T>, deps: unknown[] = []): TickState<T> {
  const tick = useTime((s) => s.tick);
  const [state, setState] = useState<{ data: T | null; dataKey: string | null; error: string | null; loading: boolean }>({
    data: null,
    dataKey: null,
    error: null,
    loading: true,
  });
  const [nonce, setNonce] = useState(0);
  const fnRef = useRef(fn);
  fnRef.current = fn;
  const flight = useRef<{ key: string; ac: AbortController } | null>(null);
  // the project / source in effect is part of the question
  const scopeKey = useScopeKey();
  const question = `${JSON.stringify(deps)}@${scopeKey}`;
  const key = question + nonce;
  useEffect(() => {
    if (flight.current) {
      if (flight.current.key === key) return; // same question still in flight: skip this tick
      flight.current.ac.abort();
    }
    const ac = new AbortController();
    const mine = { key, ac };
    flight.current = mine;
    const { from, to } = useTime.getState();
    setState((s) => (s.loading ? s : { ...s, loading: true }));
    fnRef.current({ from, to }, ac.signal)
      .then(
        (data) => !ac.signal.aborted && setState({ data, dataKey: question, error: null, loading: false }),
        (e) => !ac.signal.aborted && !isAbort(e) && setState((s) => ({ ...s, error: errorMessage(e), loading: false })),
      )
      .finally(() => {
        if (flight.current === mine) flight.current = null;
      });
  }, [tick, key]);
  // Unmount: abort AND forget the request. Leaving `flight` set would make a remount (React
  // StrictMode mounts twice in development) believe the same question is still in flight.
  useEffect(
    () => () => {
      flight.current?.ac.abort();
      flight.current = null;
    },
    [],
  );
  return {
    data: state.data,
    stale: state.data !== null && state.dataKey !== question,
    error: state.error,
    loading: state.loading,
    reload: useCallback(() => setNonce((n) => n + 1), []),
  };
}

// ------------------------------------------------------------- batch query

export interface BatchState {
  /** Latest answer per query id. Kept while a refresh is in flight. */
  results: Record<string, QueryResult>;
  /** Server-reported time for the whole batch. */
  ms: number | null;
  /** Transport-level failure (the whole batch). Per-query errors live in `results[id].error`. */
  error: string | null;
  loading: boolean;
  /** Ids that have been asked for but not answered yet. */
  pending: ReadonlySet<string>;
  refetch: () => void;
}

const MAX_BATCH = 64;

/**
 * Sends ONE `POST /api/query` for all the given queries and re-sends it whenever the
 * global time ticks. If the previous batch is still in flight when a live tick arrives the
 * tick is skipped; if the question itself changed (queries or window) the old request
 * is aborted instead.
 */
export function useBatchQuery(
  queries: Query[],
  opts: { enabled?: boolean; interval?: Interval; report?: boolean; debounceMs?: number } = {},
): BatchState {
  const { enabled = true, interval = 'auto', report = true, debounceMs = 0 } = opts;
  const tick = useTime((s) => s.tick);
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));

  const body = useMemo(() => JSON.stringify(queries), [queries]);
  // the project / source in effect is part of the question: a change aborts and asks again
  const scopeKey = useScopeKey();
  const question = `${body}|${range ?? `${absFrom}-${absTo}`}|${interval}|${scopeKey}`;

  const [state, setState] = useState<Omit<BatchState, 'refetch' | 'pending'>>({ results: {}, ms: null, error: null, loading: false });
  const [nonce, setNonce] = useState(0);
  const flight = useRef<{ question: string; ac: AbortController } | null>(null);
  const answered = useRef(new Map<string, string>());

  useEffect(() => {
    if (!enabled) return;
    const list = JSON.parse(body) as Query[];
    if (!list.length) return;

    if (flight.current) {
      if (flight.current.question === question) return; // previous refresh still running
      flight.current.ac.abort();
      flight.current = null;
    }

    let timer: number | null = null;
    const start = () => {
      timer = null;
      const ac = new AbortController();
      const mine = { question, ac };
      flight.current = mine;
      const { from, to } = useTime.getState();
      setState((s) => (s.loading ? s : { ...s, loading: true }));
      const chunks: Query[][] = [];
      for (let i = 0; i < list.length; i += MAX_BATCH) chunks.push(list.slice(i, i + MAX_BATCH));
      Promise.all(
        chunks.map((qs) => postQuery({ from, to, interval, tz_offset_min: tzOffsetMin(), queries: qs }, ac.signal)),
      )
        .then((responses) => {
          if (ac.signal.aborted) return;
          const ms = responses.reduce((m, r) => Math.max(m, r.ms), 0);
          const fresh: Record<string, QueryResult> = {};
          for (const r of responses) for (const res of r.results ?? []) fresh[res.id] = res;
          for (const q of list) {
            answered.current.set(q.id, JSON.stringify(q));
            fresh[q.id] ??= { id: q.id, error: 'The server did not answer this query' };
          }
          setState((s) => ({ results: { ...s.results, ...fresh }, ms, error: null, loading: false }));
          if (report) useUi.getState().reportBatch(ms, list.length);
        })
        .catch((e) => {
          if (ac.signal.aborted || isAbort(e)) return;
          setState((s) => ({ ...s, error: e instanceof ApiError ? e.message : errorMessage(e), loading: false }));
        })
        .finally(() => {
          if (flight.current === mine) flight.current = null;
        });
    };
    if (debounceMs > 0) timer = window.setTimeout(start, debounceMs);
    else start();
    return () => {
      if (timer !== null) clearTimeout(timer);
    };
  }, [enabled, question, body, interval, tick, nonce, report, debounceMs]);

  // Unmount: abort and forget, so a remount (StrictMode) asks again instead of waiting forever.
  useEffect(
    () => () => {
      flight.current?.ac.abort();
      flight.current = null;
    },
    [],
  );

  const pending = useMemo(() => {
    const out = new Set<string>();
    for (const q of queries) if (answered.current.get(q.id) !== JSON.stringify(q)) out.add(q.id);
    return out;
    // `state.results` changes when answers land
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [queries, state.results]);

  return { ...state, pending, refetch: useCallback(() => setNonce((n) => n + 1), []) };
}

// -------------------------------------------------------------------- misc

export function useDebounced<T>(value: T, ms: number): T {
  const [v, setV] = useState(value);
  useEffect(() => {
    const t = setTimeout(() => setV(value), ms);
    return () => clearTimeout(t);
  }, [value, ms]);
  return v;
}

/** Content-box size of an element, tracked with a ResizeObserver. */
export function useElementSize<T extends HTMLElement>(): [(el: T | null) => void, { width: number; height: number }, T | null] {
  const [el, ref] = useState<T | null>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  useLayoutEffect(() => {
    if (!el) return;
    const apply = (w: number, h: number) =>
      setSize((s) => (Math.abs(s.width - w) < 0.5 && Math.abs(s.height - h) < 0.5 ? s : { width: w, height: h }));
    apply(el.clientWidth, el.clientHeight);
    const ro = new ResizeObserver((entries) => {
      const r = entries[0]?.contentRect;
      if (r) apply(r.width, r.height);
    });
    ro.observe(el);
    return () => ro.disconnect();
  }, [el]);
  return [ref, size, el];
}

export function useLocalStorage<T>(key: string, initial: T): [T, (v: T | ((p: T) => T)) => void] {
  const [value, setValue] = useState<T>(() => {
    try {
      const raw = localStorage.getItem(key);
      return raw === null ? initial : (JSON.parse(raw) as T);
    } catch {
      return initial;
    }
  });
  const set = useCallback(
    (v: T | ((p: T) => T)) =>
      setValue((prev) => {
        const next = typeof v === 'function' ? (v as (p: T) => T)(prev) : v;
        try {
          localStorage.setItem(key, JSON.stringify(next));
        } catch {
          /* quota / private mode */
        }
        return next;
      }),
    [key],
  );
  return [value, set];
}

/** Close on outside pointer-down or Escape. */
export function useDismiss(open: boolean, onClose: () => void, refs: React.RefObject<HTMLElement | null>[]): void {
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    if (!open) return;
    const onDown = (e: PointerEvent) => {
      const t = e.target as Node;
      if (refs.some((r) => r.current?.contains(t))) return;
      closeRef.current();
    };
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && closeRef.current();
    document.addEventListener('pointerdown', onDown, true);
    document.addEventListener('keydown', onKey);
    return () => {
      document.removeEventListener('pointerdown', onDown, true);
      document.removeEventListener('keydown', onKey);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);
}
