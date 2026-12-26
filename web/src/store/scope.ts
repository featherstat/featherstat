// Which project (and source) the data on screen is about (docs/PROJECTS.md, "Scope").
//
// The choice is made in the top bar, mirrored into the URL (`?project=&source=`, slugs) so a
// link shows the same thing to whoever opens it, and remembered in this browser. A dashboard
// that is pinned to a project overrides the choice while it is on screen (`pin`).
//
// The effective scope is handed to api/client.ts, which adds it to every reading route.
import { create } from 'zustand';
import { listProjects, setRequestScope } from '../api/client';
import type { Project, Source, SourceType } from '../api/types';

export interface ScopeRef {
  project: string | null;
  source: string | null;
}

export interface ScopeState extends ScopeRef {
  /** Projects that accept data (not the removed ones), oldest first, with their sources. */
  projects: Project[];
  sourceTypes: SourceType[];
  /** False until `GET /api/projects` has answered once (or failed). */
  loaded: boolean;
  /** Set while a pinned dashboard is on screen: its project / source win over the choice. */
  pin: ScopeRef | null;
  load: () => Promise<void>;
  choose: (project: string | null, source?: string | null) => void;
  setPin: (pin: ScopeRef | null) => void;
}

const KEY = 'fs.scope';
export const SCOPE_PARAMS = ['project', 'source'] as const;

function remembered(): ScopeRef {
  try {
    const v = JSON.parse(localStorage.getItem(KEY) ?? 'null') as Partial<ScopeRef> | null;
    if (v && typeof v.project === 'string' && v.project) return { project: v.project, source: typeof v.source === 'string' && v.source ? v.source : null };
  } catch {
    /* private mode, or not JSON */
  }
  return { project: null, source: null };
}

function remember(s: ScopeRef): void {
  try {
    if (s.project) localStorage.setItem(KEY, JSON.stringify({ project: s.project, source: s.source }));
    else localStorage.removeItem(KEY);
  } catch {
    /* private mode */
  }
}

/** The scope a URL names, or null when it names none. `project=*` and an empty value mean all projects. */
export function scopeFromParams(sp: URLSearchParams): ScopeRef | null {
  if (!sp.has('project')) return null;
  const p = (sp.get('project') ?? '').trim();
  if (!p || p === '*') return { project: null, source: null };
  const s = (sp.get('source') ?? '').trim();
  return { project: p, source: s && s !== '*' ? s : null };
}

export function scopeToParams(s: ScopeRef, sp: URLSearchParams): void {
  for (const k of SCOPE_PARAMS) sp.delete(k);
  if (!s.project) return;
  sp.set('project', s.project);
  if (s.source) sp.set('source', s.source);
}

const initial: ScopeRef = (typeof location !== 'undefined' ? scopeFromParams(new URLSearchParams(location.search)) : null) ?? remembered();

const effective = (s: Pick<ScopeState, 'project' | 'source' | 'pin'>): ScopeRef => s.pin ?? { project: s.project, source: s.source };

/** Slugs for whatever names a project / source: a slug or a UUID. null when it is not in the list. */
function settle(projects: Project[], ref: ScopeRef): ScopeRef {
  if (!ref.project) return { project: null, source: null };
  const p = projects.find((x) => x.slug === ref.project || x.id === ref.project);
  if (!p) return { project: null, source: null };
  const s = ref.source ? p.sources.find((x) => x.slug === ref.source || x.id === ref.source) : undefined;
  return { project: p.slug, source: s ? s.slug : null };
}

let inFlight: Promise<void> | null = null;

export const useScope = create<ScopeState>((set, get) => ({
  ...initial,
  projects: [],
  sourceTypes: ['website', 'mobile_app', 'backend_service', 'database', 'other'],
  loaded: false,
  pin: null,

  load: () => {
    inFlight ??= listProjects()
      .then(
        (r) => {
          // A project that is gone (removed, another server's link) must not stay chosen: the
          // server answers 400 for a scope it does not know.
          const now = settle(r.projects, get());
          set({ projects: r.projects, sourceTypes: r.source_types?.length ? r.source_types : get().sourceTypes, loaded: true, ...now });
        },
        () => {
          // The list cannot be read (server down, or a key without a role): show all projects.
          if (!get().loaded) set({ loaded: true, project: null, source: null });
        },
      )
      .finally(() => {
        inFlight = null;
      });
    return inFlight;
  },

  choose: (project, source = null) => {
    const s = get();
    const next = s.loaded ? settle(s.projects, { project, source }) : { project, source: project ? source : null };
    if (next.project === s.project && next.source === s.source) return;
    remember(next);
    set(next);
  },

  setPin: (pin) => {
    const was = get().pin;
    if ((was?.project ?? null) === (pin?.project ?? null) && (was?.source ?? null) === (pin?.source ?? null) && !!was === !!pin) return;
    set({ pin });
  },
}));

// The client always sends what is in effect. Subscribing here (not in a component) means the
// request scope has changed before any component re-renders and asks again.
setRequestScope(effective(useScope.getState()));
useScope.subscribe((s) => setRequestScope(effective(s)));

/** Changes whenever the scope in effect changes: a dependency for anything that fetches scoped data. */
export const useScopeKey = (): string =>
  useScope((s) => {
    const e = effective(s);
    return `${e.project ?? ''}|${e.source ?? ''}`;
  });

/** The project and source in effect (pin first), as records. */
export function useScopeNow(): { project: Project | null; source: Source | null; pinned: boolean } {
  const projects = useScope((s) => s.projects);
  const key = useScopeKey();
  const pinned = useScope((s) => s.pin !== null);
  const [p, src] = key.split('|');
  const project = projects.find((x) => x.slug === p) ?? null;
  return { project, source: project?.sources.find((x) => x.slug === src) ?? null, pinned };
}

/** A project by UUID or slug, from the loaded list. */
export const findProject = (projects: Project[], ref: string | null | undefined): Project | null =>
  ref ? (projects.find((p) => p.id === ref || p.slug === ref) ?? null) : null;
export const findSource = (project: Project | null, ref: string | null | undefined): Source | null =>
  project && ref ? (project.sources.find((s) => s.id === ref || s.slug === ref) ?? null) : null;

/** The scope a pin (UUIDs or slugs, as a dashboard stores them) stands for: slugs when the
 *  project is in the list, else what was given — the server still knows a removed project. */
export function pinRef(projects: Project[], project: string | null | undefined, source: string | null | undefined): ScopeRef | null {
  if (!project) return null;
  const p = findProject(projects, project);
  if (!p) return { project, source: source ?? null };
  const s = findSource(p, source);
  return { project: p.slug, source: s ? s.slug : (source ?? null) };
}

export const SOURCE_TYPE_WORD: Record<SourceType, string> = {
  website: 'Website',
  mobile_app: 'Mobile app',
  backend_service: 'Backend service',
  database: 'Database',
  other: 'Other',
};
export const sourceTypeWord = (t: string): string => SOURCE_TYPE_WORD[t as SourceType] ?? t;
