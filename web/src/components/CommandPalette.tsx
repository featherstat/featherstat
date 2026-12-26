// The command palette (⌘K / Ctrl+K, or the search button in the top bar): jump to a page, a
// dashboard, an example, a saved funnel, an event, a field or a time range — or type a question
// such as "signups by country last 30 days" and run it. Questions are read by plain keyword
// matching (lib/ask.ts); the interpreted sentence is shown before anything runs.
import { useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useLocation, useNavigate } from 'react-router-dom';
import { getDashboard, getRequestScope, listDashboards, postQuery, tzOffsetMin } from '../api/client';
import type { Query } from '../api/types';
import { exploreHref, interpret, knownValues, type Interpretation, type KnownValues } from '../lib/ask';
import { useVocabulary } from '../lib/catalog';
import { goalEvent, resolveExamples } from '../lib/examples';
import { fuzzyScore } from '../lib/fuzzy';
import { cap, filterFields, makeSentence, rangeWords, sentenceText, STANDARD_EVENTS, type Vocabulary } from '../lib/measures';
import { isFunnel } from '../lib/widgets';
import { NAV } from '../nav';
import { useCanSql } from '../store/auth';
import { useScope } from '../store/scope';
import { RANGE_PRESETS, useTime } from '../store/time';
import { Icon } from './Icon';
import './CommandPalette.css';

const OPEN_EVENT = 'fs:palette';
/** Open the palette from anywhere (the top bar button). */
export const openPalette = (): void => void window.dispatchEvent(new Event(OPEN_EVENT));

const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
export const PALETTE_KEYS = isMac ? '⌘K' : 'Ctrl K';

type Kind = 'Ask' | 'Recent' | 'Page' | 'Project' | 'Dashboard' | 'Example' | 'Funnel' | 'Event' | 'Field' | 'Time';

interface Item {
  id: string;
  kind: Kind;
  label: string;
  hint?: string;
  icon: string;
  href?: string;
  range?: string;
  /** Choose this project in the top bar (a slug; '' = all projects). */
  project?: string;
  keywords?: string[];
}

// ---- recents (this browser only)
const recentKey = (): string => 'fs.palette.recent';
const MAX_RECENT = 8;
function readRecent(): Item[] {
  try {
    const raw = JSON.parse(localStorage.getItem(recentKey()) ?? '[]') as Item[];
    return Array.isArray(raw) ? raw.filter((r) => r && typeof r.id === 'string' && typeof r.label === 'string').slice(0, MAX_RECENT) : [];
  } catch {
    return [];
  }
}
function pushRecent(it: Item): void {
  try {
    const next = [it, ...readRecent().filter((r) => r.id !== it.id)].slice(0, MAX_RECENT);
    localStorage.setItem(recentKey(), JSON.stringify(next));
  } catch {
    /* private mode */
  }
}

// ---- things fetched when the palette opens, cached briefly
const CACHE_MS = 120_000;
let dashCache: { at: number; scope: string; items: Item[] } | null = null;
/** Both caches hold answers about one project / source. */
const scopeNow = (): string => {
  const s = getRequestScope();
  return `${s.project ?? ''}|${s.source ?? ''}`;
};
let valuesCache: { at: number; key: string; values: KnownValues } | null = null;

async function loadDashboards(): Promise<Item[]> {
  const scope = scopeNow();
  if (dashCache && dashCache.scope === scope && Date.now() - dashCache.at < CACHE_MS) return dashCache.items;
  const { dashboards } = await listDashboards();
  const items: Item[] = dashboards.map((d) => ({ id: `dash:${d.id}`, kind: 'Dashboard', label: d.title || d.id, hint: d.description || `${d.widget_count} widgets`, icon: 'dashboards', href: `/dashboards/${encodeURIComponent(d.id)}`, keywords: d.tags }));
  // Saved funnels are funnel widgets on dashboards: read the documents (a handful of small requests).
  const docs = await Promise.all(dashboards.slice(0, 20).map((d) => getDashboard(d.id).catch(() => null)));
  for (const doc of docs) {
    for (const w of doc?.widgets ?? []) {
      if (w.type !== 'funnel' || !isFunnel(w.query)) continue;
      items.push({ id: `funnel:${doc!.id}:${w.id}`, kind: 'Funnel', label: w.title || 'Funnel', hint: `saved on ${doc!.title}`, icon: 'funnels', href: `/funnels?q=${encodeURIComponent(JSON.stringify(w.query))}`, keywords: w.query.steps.map((s) => s.label) });
    }
  }
  dashCache = { at: Date.now(), scope, items };
  return items;
}

/** The most common values of the text fields, in ONE batched query: lets "mobile" or "germany" be understood. */
async function loadValues(vocab: Vocabulary, signal: AbortSignal): Promise<KnownValues> {
  const { from, to, range } = useTime.getState();
  const key = `${range ?? `${from}-${to}`}@${scopeNow()}`;
  if (valuesCache && valuesCache.key === key && Date.now() - valuesCache.at < CACHE_MS) return valuesCache.values;
  const queries: Query[] = [];
  for (const ds of vocab.schema.datasets) {
    if (ds.name === 'sessions' || ds.name === 'metrics') continue;
    for (const f of ds.fields) {
      if (f.role !== 'dimension' || f.type !== 'string' || queries.length >= 48) continue;
      queries.push({ id: `${ds.name}|${f.name}`, shape: 'table', series: [{ key: 'a', dataset: ds.name, agg: 'count' }], group_by: [f.name], limit: 25 });
    }
  }
  if (!queries.length) return new Map();
  const res = await postQuery({ from, to, tz_offset_min: tzOffsetMin(), queries }, signal);
  const rows: { dataset: string; field: string; value: string }[] = [];
  for (const r of res.results) {
    if (r.error !== undefined || r.shape !== 'table') continue;
    const [dataset, field] = r.id.split('|');
    for (const row of r.rows) if (typeof row[0] === 'string' && row[0] && row[0].length <= 40) rows.push({ dataset, field, value: row[0] });
  }
  const values = knownValues(rows);
  valuesCache = { at: Date.now(), key, values };
  return values;
}

const KIND_ORDER: Kind[] = ['Ask', 'Recent', 'Page', 'Project', 'Dashboard', 'Example', 'Funnel', 'Event', 'Field', 'Time'];

export function CommandPalette() {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === 'k') {
        e.preventDefault();
        setOpen((o) => !o);
      }
    };
    const onOpen = () => setOpen(true);
    document.addEventListener('keydown', onKey);
    window.addEventListener(OPEN_EVENT, onOpen);
    return () => {
      document.removeEventListener('keydown', onKey);
      window.removeEventListener(OPEN_EVENT, onOpen);
    };
  }, []);
  // Close on navigation, whatever caused it.
  const { pathname, search } = useLocation();
  useEffect(() => setOpen(false), [pathname, search]);
  return open ? <Panel onClose={() => setOpen(false)} /> : null;
}

function Panel({ onClose }: { onClose: () => void }) {
  const navigate = useNavigate();
  const canSql = useCanSql();
  const projects = useScope((s) => s.projects);
  const chosen = useScope((s) => s.project);
  const choose = useScope((s) => s.choose);
  const { vocab, catalog } = useVocabulary();
  const range = useTime((s) => s.range);
  const setRange = useTime((s) => s.setRange);
  const [q, setQ] = useState('');
  const [active, setActive] = useState(0);
  const [remote, setRemote] = useState<Item[]>(dashCache && dashCache.scope === scopeNow() ? dashCache.items : []);
  const [values, setValues] = useState<KnownValues>(valuesCache?.values ?? new Map());
  const [recent] = useState(readRecent);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const prevFocus = useRef<HTMLElement | null>(null);

  useEffect(() => {
    prevFocus.current = document.activeElement as HTMLElement | null;
    input.current?.focus();
    let alive = true;
    loadDashboards().then((items) => alive && setRemote(items), () => undefined);
    return () => {
      alive = false;
      prevFocus.current?.focus?.();
    };
  }, []);
  // Known values are only needed once something is typed.
  const wantsValues = q.trim().length >= 3;
  useEffect(() => {
    if (!wantsValues || !vocab) return;
    const ac = new AbortController();
    loadValues(vocab, ac.signal).then((v) => !ac.signal.aborted && setValues(v), () => undefined);
    return () => ac.abort();
  }, [wantsValues, vocab]);

  const statics = useMemo<Item[]>(() => {
    const out: Item[] = NAV.filter((n) => n.path !== '/sql' || canSql).map((n) => ({ id: `page:${n.path}`, kind: 'Page', label: n.label, hint: n.group, icon: n.icon, href: n.path, keywords: n.path === '/projects' ? ['sources', 'keys', 'ingest key', 'snippet'] : undefined }));
    if (projects.length > 0) {
      out.push({ id: 'project:', kind: 'Project', label: 'All projects', hint: chosen ? 'show every project' : 'shown now', icon: 'project', project: '', keywords: ['switch project', 'every project'] });
      for (const p of projects) out.push({ id: `project:${p.slug}`, kind: 'Project', label: p.name, hint: p.slug === chosen ? 'shown now' : 'show this project', icon: 'project', project: p.slug, keywords: [p.slug, 'switch project'] });
    }
    if (vocab) {
      if (catalog.loaded) {
        for (const e of resolveExamples(vocab, catalog)) if (!e.missing) out.push({ id: `ex:${e.id}`, kind: 'Example', label: e.question, hint: e.group, icon: 'examples', href: e.href });
      }
      for (const name of catalog.events) {
        const id = name === 'pageview' ? 'pageviews' : `event:${name}`;
        const thing = vocab.things.find((t) => t.id === id);
        if (!thing) continue;
        out.push({ id: `event:${name}`, kind: 'Event', label: cap(thing.label), hint: STANDARD_EVENTS.includes(name) ? `event ${name}` : `your event “${name}”`, icon: 'events', href: exploreHref(vocab, makeSentence({ terms: [{ sel: { thing: id } }] }), 'line'), keywords: [name, name.replace(/[_-]+/g, ' ')] });
      }
      const seen = new Set<string>();
      for (const ds of vocab.schema.datasets) {
        const base = ds.name === 'events' && vocab.things.some((t) => t.id === 'visitors') ? 'visitors' : vocab.things.find((t) => t.dataset === ds.name && t.kind === 'rows' && !t.filter)?.id;
        const thing = base ? vocab.things.find((t) => t.id === base) : undefined;
        if (!thing || ds.name === 'sessions') continue;
        for (const f of filterFields(vocab, [ds.name])) {
          if (f.type !== 'string' || f.json || seen.has(f.name)) continue;
          seen.add(f.name);
          out.push({ id: `field:${ds.name}.${f.name}`, kind: 'Field', label: `By ${f.label}`, hint: `${thing.label} split by ${f.label}`, icon: 'table', href: exploreHref(vocab, makeSentence({ terms: [{ sel: { thing: thing.id } }], splitBy: [f.name], limit: 10 }), 'toplist'), keywords: [f.name, `${thing.label} by ${f.label}`] });
        }
      }
    }
    for (const p of RANGE_PRESETS) out.push({ id: `time:${p}`, kind: 'Time', label: cap(rangeWords(p).replace(/^the /, '')), hint: p === range ? 'current time range' : 'set the time range', icon: 'clock', range: p, keywords: [p, `past ${rangeWords(p).replace(/^the last /, '')}`] });
    return out;
  }, [vocab, catalog, canSql, range, projects, chosen]);

  const asked = useMemo<{ item: Item; reading: Interpretation } | null>(() => {
    if (!vocab || q.trim().length < 3) return null;
    const reading = interpret(q, vocab, values);
    if (!reading) return null;
    const s = reading.sentence;
    // one bare word that only names a measure is better served by the Event / Example rows below
    const item: Item = {
      id: `ask:${q.trim().toLowerCase()}`,
      kind: 'Ask',
      label: sentenceText(vocab, s, reading.viz, reading.range ?? range ?? null),
      hint: reading.leftover.length ? `not understood: ${reading.leftover.join(', ')}` : undefined,
      icon: 'explore',
      href: exploreHref(vocab, s, reading.viz, reading.range),
    };
    return { item, reading };
  }, [vocab, q, values, range]);

  const shown = useMemo<Item[]>(() => {
    const needle = q.trim();
    if (!needle) return [...recent.map((r) => ({ ...r, kind: 'Recent' as Kind })), ...statics.filter((i) => i.kind === 'Page'), ...remote.filter((i) => i.kind === 'Dashboard').slice(0, 6)];
    const recentIds = new Map(recent.map((r, i) => [r.id, i]));
    const ranked = [...statics, ...remote]
      .map((item) => {
        let score = Math.max(fuzzyScore(needle, item.label), ...(item.keywords ?? []).map((k) => fuzzyScore(needle, k) * 0.8), item.hint ? fuzzyScore(needle, item.hint) * 0.4 : 0);
        // recent items first among equals
        if (score > 0 && recentIds.has(item.id)) score = score * 1.5 + 40;
        return { item, score };
      })
      .filter((r) => r.score > 0)
      .sort((a, b) => b.score - a.score || KIND_ORDER.indexOf(a.item.kind) - KIND_ORDER.indexOf(b.item.kind))
      .slice(0, 30)
      .map((r) => r.item);
    if (!asked) return ranked;
    // A phrase that names a measure, has more to it than the name, and leaves no word unexplained
    // is a question: it goes first. Anything less sure follows the best direct matches.
    const r = asked.reading;
    const sure = r.namedMeasure && !r.leftover.length && (r.sentence.splitBy.length > 0 || (r.sentence.filters?.length ?? 0) > 0 || !!r.range || needle.split(/\s+/).length > 2);
    return sure || !ranked.length ? [asked.item, ...ranked] : [...ranked.slice(0, 3), asked.item, ...ranked.slice(3)];
  }, [q, statics, remote, recent, asked]);

  useEffect(() => setActive(0), [q]);
  useEffect(() => {
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [active]);

  const run = (it: Item) => {
    pushRecent({ ...it, kind: it.kind === 'Recent' ? (it.id.split(':')[0] === 'ask' ? 'Ask' : it.kind) : it.kind });
    if (it.range && !it.href) setRange(it.range);
    if (it.project !== undefined && !it.href) choose(it.project || null);
    onClose();
    if (it.href) navigate(it.href);
  };

  const example = useMemo(() => {
    const own = goalEvent(catalog);
    return own ? `${own.replace(/[_-]+/g, ' ')} by country last 30 days` : catalog.rows?.events ? 'visitors by country last 30 days' : 'requests by route last 7 days';
  }, [catalog]);

  return createPortal(
    <div className="cmdk-scrim" onPointerDown={(e) => e.target === e.currentTarget && onClose()}>
      <div className="cmdk" role="dialog" aria-modal="true" aria-label="Search and ask">
        <div className="cmdk__top">
          <Icon name="search" size={16} />
          <input
            ref={input}
            className="cmdk__input"
            value={q}
            placeholder="Search, or ask a question"
            role="combobox"
            aria-expanded="true"
            aria-controls="cmdk-list"
            aria-activedescendant={shown[active] ? `cmdk-${active}` : undefined}
            aria-label="Search pages, dashboards and examples, or ask a question"
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => setQ(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setActive((a) => Math.min(shown.length - 1, a + 1));
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setActive((a) => Math.max(0, a - 1));
              } else if (e.key === 'Enter') {
                e.preventDefault();
                if (shown[active]) run(shown[active]);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                e.stopPropagation();
                onClose();
              }
            }}
          />
          <kbd className="cmdk__esc">Esc</kbd>
        </div>
        <div ref={list} id="cmdk-list" className="cmdk__list" role="listbox" aria-label="Results">
          {shown.length === 0 && <p className="cmdk__empty">Nothing matches. Try the name of a page, an event or a field, or a question such as “{example}”.</p>}
          {shown.map((it, i) => (
            <div key={`${it.kind}|${it.id}`} role="presentation">
              {!q.trim() && it.kind !== shown[i - 1]?.kind && <div className="cmdk__group">{it.kind === 'Recent' ? 'Recent' : `${it.kind}s`}</div>}
              <div
                id={`cmdk-${i}`}
                role="option"
                aria-selected={i === active}
                data-active={i === active}
                data-kind={it.kind}
                className={`cmdk__item${i === active ? ' is-active' : ''}${it.kind === 'Ask' ? ' cmdk__item--ask' : ''}`}
                onMouseEnter={() => setActive(i)}
                onMouseDown={(e) => e.preventDefault()}
                onClick={() => run(it)}
              >
                <Icon name={it.icon} size={15} />
                <span className="cmdk__text">
                  <span className="cmdk__label">{it.label}</span>
                  {it.hint && <span className="cmdk__hint">{it.hint}</span>}
                </span>
                <span className="cmdk__kind">{it.kind === 'Ask' ? 'Run this question' : it.kind === 'Recent' ? it.id.split(':')[0] === 'ask' ? 'Question' : '' : it.kind}</span>
              </div>
            </div>
          ))}
        </div>
        <div className="cmdk__foot">
          <span><kbd>↑</kbd><kbd>↓</kbd> to move</span>
          <span><kbd>Enter</kbd> to open</span>
          <span className="cmdk__try">Try “{example}”</span>
        </div>
      </div>
    </div>,
    document.body,
  );
}
