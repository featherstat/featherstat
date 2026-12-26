// Who is signed in and what their role lets them see. One server is one team: a person has
// one role for all of it (docs/PROJECTS.md). The server enforces access on every route; this
// only decides which controls are worth showing.
import { create } from 'zustand';
import { getMe, logout, onNetwork } from '../api/client';
import type { Me, Role } from '../api/types';

const RANK: Record<Role, number> = { viewer: 1, editor: 2, admin: 3 };

export interface AuthState {
  /** null until /api/me has answered, and when it cannot be read (server down): then
   *  nothing is hidden and the server decides. */
  me: Me | null;
  loaded: boolean;
  load: () => Promise<Me | null>;
}

/** Who the data on this page was fetched for. Once it is known it never changes within one
 *  page load: when the server says someone else (another login, signed out) the page is
 *  loaded afresh, so nothing fetched for the previous one stays on screen or in memory.
 *  `undefined`: not known yet. */
let identity: string | null | undefined;
const identityOf = (me: Me): string | null => (me.authenticated ? (me.user?.id ?? '') : null);

/** Leave this page load behind. Never resolves: the browser is navigating. */
export function hardGo(path: string): Promise<never> {
  window.location.assign(path);
  return new Promise<never>(() => undefined);
}

let inFlight: Promise<Me | null> | null = null;

export const useAuth = create<AuthState>((set, get) => ({
  me: null,
  loaded: false,
  load: () => {
    if (inFlight) return inFlight;
    inFlight = getMe()
      .then(
        (me) => {
          const now = identityOf(me);
          if (typeof identity === 'string' && now !== identity) {
            // What is on screen belongs to someone else: start over.
            return hardGo(me.authenticated ? '/' : window.location.pathname + window.location.search);
          }
          identity = now;
          set({ me, loaded: true });
          return me;
        },
        () => {
          // If the server is down we simply carry on; every view shows its own error state.
          set((s) => ({ me: s.me, loaded: true }));
          return get().me;
        },
      )
      .finally(() => {
        inFlight = null;
      });
    return inFlight;
  },
}));

export function roleAtLeast(me: Me | null, min: Role): boolean {
  // nothing known (server down): hide nothing, the server decides
  if (!me || !me.user) return true;
  return me.user.role !== null && RANK[me.user.role] >= RANK[min];
}

/** May the person looking at this page do what `min` can do? */
export const useCan = (min: Role): boolean => useAuth((s) => roleAtLeast(s.me, min));
export const useCanSql = (): boolean => useAuth((s) => roleAtLeast(s.me, s.me?.sql_role ?? 'editor'));

export const ROLE_WORD: Record<Role, string> = { admin: 'Admin', editor: 'Editor', viewer: 'Viewer' };
export const ROLE_HELP: Record<Role, string> = {
  admin: 'Everything, including people and invitations, projects, sources and their keys, API keys, what is kept and the audit log.',
  editor: 'Creates and changes dashboards, alerts, channels and monitors, and can run SQL.',
  viewer: 'Looks at dashboards and explores data in every project. Cannot change anything.',
};

/** `then`: where to go afterwards (default: the start page). */
export async function signOut(then: string = '/'): Promise<never> {
  try {
    await logout();
  } catch {
    /* the fresh load shows what the server thinks */
  }
  return hardGo(then);
}

// A session that ends mid-visit shows up as a 401 on any request, a changed role as a 403:
// ask the server again who we are, so the sign-in screen or the right controls appear.
let lastCheck = 0;
onNetwork((_ok, status) => {
  if ((status === 401 || status === 403) && useAuth.getState().loaded && Date.now() - lastCheck > 2000) {
    lastCheck = Date.now();
    void useAuth.getState().load();
  }
});
