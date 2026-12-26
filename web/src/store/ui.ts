// UI-level state that is not time: theme, connectivity and the latency of the last batch.
import { create } from 'zustand';
import { onNetwork } from '../api/client';

export type Theme = 'dark' | 'light';

function readTheme(): Theme {
  const t = typeof document !== 'undefined' ? document.documentElement.dataset.theme : 'dark';
  return t === 'light' ? 'light' : 'dark';
}

export interface UiState {
  theme: Theme;
  setTheme: (t: Theme) => void;
  toggleTheme: () => void;
  navCollapsed: boolean;
  toggleNav: () => void;
  /** null until the first request completes. */
  online: boolean | null;
  /** Latency of the last `/api/query` batch (server-reported `ms`). */
  batchMs: number | null;
  batchQueries: number;
  batchAt: number | null;
  reportBatch: (ms: number, queries: number) => void;
}

function readFlag(key: string): boolean {
  try {
    return localStorage.getItem(key) === '1';
  } catch {
    return false;
  }
}

export const useUi = create<UiState>((set, get) => ({
  theme: readTheme(),
  setTheme: (theme) => {
    document.documentElement.dataset.theme = theme;
    try {
      localStorage.setItem('fs.theme', theme);
    } catch {
      /* private mode */
    }
    set({ theme });
  },
  toggleTheme: () => get().setTheme(get().theme === 'dark' ? 'light' : 'dark'),
  navCollapsed: readFlag('fs.nav'),
  toggleNav: () => {
    const v = !get().navCollapsed;
    try {
      localStorage.setItem('fs.nav', v ? '1' : '0');
    } catch {
      /* private mode */
    }
    set({ navCollapsed: v });
  },
  online: null,
  batchMs: null,
  batchQueries: 0,
  batchAt: null,
  reportBatch: (batchMs, batchQueries) => set({ batchMs, batchQueries, batchAt: Date.now() }),
}));

onNetwork((ok) => {
  if (useUi.getState().online !== ok) useUi.setState({ online: ok });
});
