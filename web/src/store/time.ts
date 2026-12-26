// Global time + refresh state. One small zustand store; the shell mirrors it
// into the URL query string (see components/Shell.tsx → useUrlSync).
import { create } from 'zustand';

export const RANGE_PRESETS = ['5m', '15m', '1h', '4h', '24h', '2d', '7d', '30d', '90d'] as const;
export const REFRESH_OPTIONS = [1000, 5000, 10000, 30000, 0] as const;
export const DEFAULT_RANGE = '24h';
export const DEFAULT_REFRESH_MS = 10000;

const UNIT_MS: Record<string, number> = { s: 1000, m: 60_000, h: 3_600_000, d: 86_400_000, w: 604_800_000 };

/** `"24h"` → 86400000. Returns null for anything that is not `<number><s|m|h|d|w>`. */
export function parseRange(range: string): number | null {
  const m = /^(\d+)([smhdw])$/.exec(range.trim());
  if (!m) return null;
  const n = Number(m[1]);
  return n > 0 ? n * UNIT_MS[m[2]] : null;
}

export interface TimeWindow {
  /** Relative preset such as `24h`, or null when the window is absolute. */
  range: string | null;
  from: number;
  to: number;
}

export interface TimeState extends TimeWindow {
  /** Live = re-resolve a relative window every `refreshMs`. */
  live: boolean;
  /** 0 = off. */
  refreshMs: number;
  /** Bumped on every refresh; data hooks re-fetch when it changes. */
  tick: number;
  /** Windows to go back to after drag-zooming. */
  zoomStack: TimeWindow[];
  /** False until the user (or a shared URL) chose a time; dashboards may apply their own default until then. */
  explicit: boolean;

  /** Choose a relative preset; resumes live mode. */
  setRange: (range: string) => void;
  /** Choose an absolute window; pauses live mode. */
  setAbsolute: (from: number, to: number) => void;
  /** Drag-to-zoom: like setAbsolute, but remembers where to zoom back out to. */
  zoom: (from: number, to: number) => void;
  /** Undo the last zoom; with nothing to undo, widens the window 2× around its centre. */
  zoomOut: () => void;
  setLive: (live: boolean) => void;
  setRefreshMs: (ms: number) => void;
  /** Re-resolve a relative window against the clock and bump `tick`. */
  refresh: () => void;
  /** A dashboard's own default time; ignored once the time is explicit. */
  applyDefault: (range: string | undefined, refreshMs: number | undefined) => void;
  /** Replace the state from URL parameters. */
  hydrate: (p: Partial<Pick<TimeState, 'range' | 'from' | 'to' | 'live' | 'refreshMs'>>) => void;
}

function resolve(range: string, now = Date.now()): { from: number; to: number } {
  const dur = parseRange(range) ?? parseRange(DEFAULT_RANGE)!;
  return { from: now - dur, to: now };
}

export const TIME_PARAMS = ['range', 'from', 'to', 'live', 'refresh'] as const;

/** Read time state out of URL parameters. Returns null when the URL carries none. */
export function timeFromParams(sp: URLSearchParams): Parameters<TimeState['hydrate']>[0] | null {
  const out: Parameters<TimeState['hydrate']>[0] = {};
  const range = sp.get('range');
  const from = Number(sp.get('from'));
  const to = Number(sp.get('to'));
  if (range && parseRange(range)) out.range = range;
  else if (sp.has('from') && sp.has('to') && Number.isFinite(from) && Number.isFinite(to) && to > from) {
    out.range = null;
    out.from = from;
    out.to = to;
  }
  if (sp.has('live')) out.live = sp.get('live') !== '0';
  if (sp.has('refresh')) {
    const r = Number(sp.get('refresh'));
    if (Number.isFinite(r) && r >= 0) out.refreshMs = r;
  }
  return Object.keys(out).length ? out : null;
}

/** Write time state into URL parameters (only once the time is explicit). */
export function timeToParams(s: TimeState, sp: URLSearchParams): void {
  for (const k of TIME_PARAMS) sp.delete(k);
  if (!s.explicit) return;
  if (s.range) sp.set('range', s.range);
  else {
    sp.set('from', String(Math.round(s.from)));
    sp.set('to', String(Math.round(s.to)));
  }
  if (s.range && !s.live) sp.set('live', '0');
  if (s.refreshMs !== DEFAULT_REFRESH_MS) sp.set('refresh', String(s.refreshMs));
}

const initial = (() => {
  const fromUrl = typeof location !== 'undefined' ? timeFromParams(new URLSearchParams(location.search)) : null;
  const range = fromUrl && 'range' in fromUrl ? (fromUrl.range ?? null) : DEFAULT_RANGE;
  const win = range ? resolve(range) : { from: fromUrl!.from!, to: fromUrl!.to! };
  return {
    range,
    ...win,
    live: range ? (fromUrl?.live ?? true) : false,
    refreshMs: fromUrl?.refreshMs ?? DEFAULT_REFRESH_MS,
    explicit: fromUrl !== null,
  };
})();

export const useTime = create<TimeState>((set, get) => ({
  ...initial,
  tick: 0,
  zoomStack: [],

  setRange: (range) => {
    if (!parseRange(range)) return;
    set((s) => ({ range, ...resolve(range), live: true, zoomStack: [], explicit: true, tick: s.tick + 1 }));
  },

  setAbsolute: (from, to) => {
    if (!(to > from)) return;
    set((s) => ({ range: null, from, to, live: false, zoomStack: [], explicit: true, tick: s.tick + 1 }));
  },

  zoom: (from, to) => {
    const s = get();
    from = Math.round(from);
    to = Math.round(to);
    if (!(to - from >= 1000)) return;
    set({
      zoomStack: [...s.zoomStack, { range: s.range, from: s.from, to: s.to }].slice(-20),
      range: null,
      from,
      to,
      live: false,
      explicit: true,
      tick: s.tick + 1,
    });
  },

  zoomOut: () => {
    const s = get();
    const prev = s.zoomStack[s.zoomStack.length - 1];
    if (prev) {
      const win = prev.range ? resolve(prev.range) : { from: prev.from, to: prev.to };
      set({
        zoomStack: s.zoomStack.slice(0, -1),
        range: prev.range,
        ...win,
        live: prev.range !== null,
        explicit: true,
        tick: s.tick + 1,
      });
      return;
    }
    const span = s.to - s.from;
    const to = Math.min(Date.now(), s.to + span / 2);
    set({ range: null, from: to - span * 2, to, live: false, explicit: true, tick: s.tick + 1 });
  },

  setLive: (live) => {
    const s = get();
    if (live && !s.range) {
      // An absolute window cannot be live: go back to the nearest relative one.
      const back = [...s.zoomStack].reverse().find((w) => w.range)?.range ?? DEFAULT_RANGE;
      set({ range: back, ...resolve(back), live: true, zoomStack: [], explicit: true, tick: s.tick + 1 });
      return;
    }
    set({
      live,
      explicit: true,
      ...(live && s.range ? { ...resolve(s.range), tick: s.tick + 1 } : {}),
      ...(live && s.refreshMs === 0 ? { refreshMs: DEFAULT_REFRESH_MS } : {}),
    });
  },

  setRefreshMs: (refreshMs) => set({ refreshMs, explicit: true }),

  refresh: () => {
    const s = get();
    set({ ...(s.range ? resolve(s.range) : {}), tick: s.tick + 1 });
  },

  applyDefault: (range, refreshMs) => {
    const s = get();
    if (s.explicit) return;
    const next: Partial<TimeState> = {};
    if (range && parseRange(range) && range !== s.range) Object.assign(next, { range, ...resolve(range), live: true, tick: s.tick + 1 });
    if (typeof refreshMs === 'number' && refreshMs >= 0) next.refreshMs = refreshMs;
    if (Object.keys(next).length) set(next);
  },

  hydrate: (p) => {
    const s = get();
    const next: Partial<TimeState> = { explicit: true, zoomStack: [] };
    if (p.range) Object.assign(next, { range: p.range, ...resolve(p.range), live: p.live ?? true });
    else if (p.range === null && p.from !== undefined && p.to !== undefined)
      Object.assign(next, { range: null, from: p.from, to: p.to, live: false });
    else if (p.live !== undefined) next.live = p.live && s.range !== null;
    if (p.refreshMs !== undefined) next.refreshMs = p.refreshMs;
    set({ ...next, tick: s.tick + 1 });
  },
}));

/** True when the window is being re-resolved on a timer. */
export const isTicking = (s: Pick<TimeState, 'live' | 'refreshMs' | 'range'>): boolean =>
  s.live && s.refreshMs > 0 && s.range !== null;

/** The window to send with a request right now (`to = Date.now()` for a live relative range). */
export function currentWindow(): { from: number; to: number } {
  const s = useTime.getState();
  return { from: s.from, to: s.to };
}
