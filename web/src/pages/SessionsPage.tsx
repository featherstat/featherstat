// Sessions: one row per visit for the global range, a summary strip, and the event
// timeline of one session in a side panel. State lives in the URL:
//   ?filter=<filter over the sessions dataset>&session=<session id>
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { getSessionEvents, getSessions } from '../api/client';
import type { Query, Session, SessionEvent } from '../api/types';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { countryName, EventChip, formatSpan, formatTs, freshWindow, place } from '../components/RowsBits';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { delta, formatCell, formatDateTime, formatNumber } from '../lib/format';
import { errorMessage, useAsync, useBatchQuery, useSchema } from '../lib/hooks';
import { quoteValue } from '../lib/vars';
import { useTime } from '../store/time';
import './SessionsPage.css';

const PAGE = 50;
/** Rows kept in the DOM; past this, narrow the filter or the range. */
const CAP = 1500;

type SessionRow = Session;

interface ListState {
  rows: SessionRow[];
  next: string | null;
  loading: boolean;
  loadingMore: boolean;
  error: string | null;
  moreError: string | null;
  ms: number | null;
}
const EMPTY_LIST: ListState = { rows: [], next: null, loading: true, loadingMore: false, error: null, moreError: null, ms: null };

const isAbort = (e: unknown) => e instanceof DOMException && e.name === 'AbortError';

export default function SessionsPage() {
  const { schema } = useSchema();
  const dataset = schema?.datasets.find((d) => d.name === 'sessions') ?? null;
  const [params, setParams] = useSearchParams();
  const applied = params.get('filter') ?? '';
  const sessionId = params.get('session');

  const patch = useCallback(
    (changes: Record<string, string | null>, replace = true) =>
      setParams(
        (p) => {
          const next = new URLSearchParams(p);
          for (const [k, v] of Object.entries(changes)) {
            if (v === null || v === '') next.delete(k);
            else next.set(k, v);
          }
          return next;
        },
        { replace },
      ),
    [setParams],
  );

  // ---- filter text → URL after a pause or on Enter
  const [text, setText] = useState(applied);
  const appliedRef = useRef(applied);
  useEffect(() => {
    if (appliedRef.current !== applied) {
      appliedRef.current = applied;
      setText(applied);
    }
  }, [applied]);
  const commit = useCallback(
    (value: string) => {
      const v = value.trim();
      if (v === appliedRef.current) return;
      appliedRef.current = v;
      patch({ filter: v });
    },
    [patch],
  );
  useEffect(() => {
    const t = setTimeout(() => commit(text), 450);
    return () => clearTimeout(t);
  }, [text, commit]);

  // ---- list
  const range = useTime((s) => s.range);
  const absFrom = useTime((s) => (s.range ? 0 : s.from));
  const absTo = useTime((s) => (s.range ? 0 : s.to));
  const [nonce, setNonce] = useState(0);
  const reqKey = `${applied}|${range ?? `${absFrom}-${absTo}`}|${nonce}`;
  const reqKeyRef = useRef(reqKey);
  reqKeyRef.current = reqKey;
  const req = useRef({ filter: applied, from: 0, to: 0 });
  const [list, setList] = useState<ListState>(EMPTY_LIST);
  const listRef = useRef(list);
  listRef.current = list;
  const moreBusy = useRef(false);
  const scroller = useRef<HTMLDivElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const ac = new AbortController();
    moreBusy.current = false;
    setList((s) => ({ ...s, loading: true, error: null, moreError: null }));
    req.current = { filter: applied, ...freshWindow() };
    getSessions({ ...req.current, limit: PAGE }, ac.signal).then(
      (res) => {
        if (ac.signal.aborted) return;
        scroller.current?.scrollTo({ top: 0 });
        setList({ ...EMPTY_LIST, rows: res.sessions ?? [], next: res.next ?? null, loading: false, ms: res.ms });
      },
      (e) => {
        if (ac.signal.aborted || isAbort(e)) return;
        setList({ ...EMPTY_LIST, loading: false, error: errorMessage(e) });
      },
    );
    return () => ac.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reqKey]);

  const loadMore = useCallback(() => {
    const cur = listRef.current;
    if (moreBusy.current || !cur.next || cur.loading || cur.rows.length >= CAP) return;
    moreBusy.current = true;
    const key = reqKeyRef.current;
    setList((s) => ({ ...s, loadingMore: true, moreError: null }));
    getSessions({ ...req.current, limit: PAGE, before: cur.next }).then(
      (res) => {
        if (reqKeyRef.current !== key) return;
        moreBusy.current = false;
        setList((s) => ({ ...s, rows: [...s.rows, ...(res.sessions ?? [])].slice(0, CAP), next: res.next ?? null, loadingMore: false, ms: res.ms }));
      },
      (e) => {
        if (reqKeyRef.current !== key) return;
        moreBusy.current = false;
        setList((s) => ({ ...s, loadingMore: false, moreError: errorMessage(e) }));
      },
    );
  }, []);

  // Infinite scroll: load the next page when the end of the list comes near.
  useEffect(() => {
    const root = scroller.current;
    const target = sentinel.current;
    if (!root || !target) return;
    const io = new IntersectionObserver((entries) => entries.some((e) => e.isIntersecting) && loadMore(), { root, rootMargin: '600px 0px' });
    io.observe(target);
    return () => io.disconnect();
  }, [loadMore, list.rows.length, list.next]);

  // ---- summary: one batch on the sessions dataset, compared with the previous window
  const queries = useMemo<Query[]>(
    () => [
      {
        id: 'ses:summary',
        shape: 'scalar',
        compare: 'previous',
        filter: applied || undefined,
        series: [
          { key: 'a', dataset: 'sessions', agg: 'count', label: 'Sessions' },
          { key: 'b', dataset: 'sessions', agg: 'avg', field: 'bounce', label: 'Bounce' },
          { key: 'c', dataset: 'sessions', agg: 'avg', field: 'duration_ms', label: 'Duration' },
          { key: 'd', dataset: 'sessions', agg: 'avg', field: 'pageviews', label: 'Pages' },
        ],
      },
    ],
    [applied],
  );
  const batch = useBatchQuery(queries);
  const summary = batch.results['ses:summary'];
  const sv = (key: string) => (summary?.shape === 'scalar' ? summary.values.find((v) => v.key === key) : undefined);
  const pct = (v: number | null | undefined) => (v === null || v === undefined ? v : v * 100);

  const selectedFromList = useMemo(() => (sessionId ? (list.rows.find((r) => r.session_id === sessionId) ?? null) : null), [sessionId, list.rows]);

  return (
    <div className={`page ses${sessionId ? ' ses--detail' : ''}`}>
      <header className="page__head">
        <div>
          <h1 className="page__title">Sessions</h1>
          <p className="page__sub">Every visit in the selected time range, newest first. Open one to replay what the visitor did.</p>
        </div>
      </header>

      <div className="ses__strip">
        <Stat label="Sessions" value={sv('a')?.value} prev={sv('a')?.prev} format={(v) => formatNumber(v, 0)} />
        <Stat label="Bounce rate" value={pct(sv('b')?.value)} prev={pct(sv('b')?.prev)} format={(v) => `${v.toFixed(1)}%`} hint="sessions with a single pageview" />
        <Stat label="Avg duration" value={sv('c')?.value} prev={sv('c')?.prev} format={formatSpan} />
        <Stat label="Pages / session" value={sv('d')?.value} prev={sv('d')?.prev} format={(v) => v.toFixed(2)} />
        <div className="ses__strip-meta">
          <LatencyBadge ms={summary?.meta?.ms} source={summary?.meta?.source} rows={summary?.meta?.rows} stale={batch.loading} />
          <span>vs previous period</span>
        </div>
      </div>
      {summary?.error !== undefined && <ErrorStrip message={summary.error} />}
      {batch.error && <ErrorStrip message={`Summary refresh failed: ${batch.error}`} onRetry={batch.refetch} />}

      <div className="ses__bar">
        <FilterInput
          className="ses__filter"
          value={text}
          onChange={setText}
          dataset={dataset}
          onSubmit={() => commit(text)}
          placeholder="Filter sessions…  e.g. country:IN device:mobile bounce:0 pageviews:>3 user_id:*"
          ariaLabel="Filter sessions"
        />
      </div>

      <div className="ses__main">
        <section className="panel ses__list">
          <header className="ses__phead">
            <span className="ses__ptitle">{list.rows.length.toLocaleString('en-US')} <em>{list.rows.length === 1 ? 'session' : 'sessions'} loaded</em></span>
            <span className="ses__spacer" />
            <LatencyBadge ms={list.ms} stale={list.loading || list.loadingMore} />
            <button type="button" className="iconbtn" title="Reload sessions" aria-label="Reload sessions" onClick={() => setNonce((n) => n + 1)}>
              <Icon name="refresh" size={14} />
            </button>
          </header>
          <div className={`ses__scroll${list.loading && list.rows.length ? ' is-refreshing' : ''}`} ref={scroller}>
            <div className="ses-head" role="row">
              <span>Started</span><span className="is-right">Duration</span><span className="is-right">Pages</span><span className="is-right">Events</span>
              <span>Entry → exit</span><span>Traffic source</span><span>Place</span><span>Device</span><span />
            </div>
            {list.error ? (
              <ErrorState message={list.error} onRetry={() => setNonce((n) => n + 1)} />
            ) : list.rows.length === 0 ? (
              list.loading ? <Loading label="Loading sessions" /> : <Empty title="No sessions match" hint="Widen the time range or loosen the filter." />
            ) : (
              list.rows.map((s) => (
                <SessionLine key={s.session_id} s={s} selected={s.session_id === sessionId} onOpen={() => patch({ session: s.session_id === sessionId ? null : s.session_id }, false)} />
              ))
            )}
            <div ref={sentinel} />
            {list.rows.length > 0 && (
              <div className="ses__foot">
                {list.moreError ? (
                  <>Could not load more: {list.moreError} <button type="button" className="btn btn--sm" onClick={loadMore}>Retry</button></>
                ) : list.loadingMore ? (
                  'Loading older sessions…'
                ) : list.rows.length >= CAP ? (
                  `Showing the newest ${CAP.toLocaleString('en-US')} sessions. Narrow the time range or the filter to see older ones.`
                ) : list.next ? (
                  <button type="button" className="btn btn--sm btn--ghost" onClick={loadMore}>Load older sessions</button>
                ) : (
                  'End of the time range.'
                )}
              </div>
            )}
          </div>
        </section>

        {sessionId && <SessionDetail key={sessionId} id={sessionId} known={selectedFromList} onClose={() => patch({ session: null }, false)} />}
      </div>
    </div>
  );
}

function Stat({ label, value, prev, format, hint }: {
  label: string;
  value: number | null | undefined;
  prev: number | null | undefined;
  format: (v: number) => string;
  hint?: string;
}) {
  const d = delta(value, prev);
  return (
    <section className="panel ses__stat" title={hint}>
      <span className="ses__stat-label">{label}</span>
      <span className="ses__stat-row">
        <span className="ses__stat-value">{value === null || value === undefined ? '–' : format(value)}</span>
        {d && <span className={`delta delta--${d.dir}`} title={prev !== null && prev !== undefined ? `previous period: ${format(prev)}` : undefined}>{d.text}</span>}
      </span>
    </section>
  );
}

function SessionLine({ s, selected, onOpen }: { s: SessionRow; selected: boolean; onOpen: () => void }) {
  const same = s.entry_path === s.exit_path;
  return (
    <div
      role="row"
      tabIndex={0}
      className={`ses-row${selected ? ' is-selected' : ''}`}
      onClick={onOpen}
      onKeyDown={(e) => e.key === 'Enter' && onOpen()}
    >
      <span className="ses-row__ts">{formatTs(s.start).slice(0, -4)}</span>
      <span className="is-right is-num">{s.duration_ms > 0 ? formatSpan(s.duration_ms) : <i className="ses-dim">–</i>}</span>
      <span className="is-right is-num">{s.pageviews}</span>
      <span className="is-right is-num">{s.events}</span>
      <span className="ses-row__path" title={same ? s.entry_path : `${s.entry_path} → ${s.exit_path}`}>
        {s.entry_path || '–'}
        {!same && <><i className="ses-row__arrow">→</i>{s.exit_path || '–'}</>}
      </span>
      <span title={`${s.source} · ${s.channel}`}>{s.source || '–'} <i className="ses-dim">{s.channel}</i></span>
      <span title={[s.city, s.region, countryName(s.country)].filter(Boolean).join(', ')}>{place(s.city, s.country) || '–'}</span>
      <span title={`${s.device} · ${s.browser} · ${s.os}`}>{s.device} <i className="ses-dim">{[s.browser, s.os].filter(Boolean).join(' · ')}</i></span>
      <span className="ses-row__marks">
        {s.user_id ? <span className="ses-mark ses-mark--user" title={`Signed in: ${s.user_id}`}>user</span> : null}
        {s.bounce ? <span className="ses-mark" title="Bounce: a single pageview">bounce</span> : null}
      </span>
    </div>
  );
}

// ------------------------------------------------------------------- detail

/** A deep link to a session that is not in the loaded list: ask for that one row, whatever the time range. */
async function findSession(id: string, signal: AbortSignal): Promise<SessionRow | null> {
  if (!/^-?\d{1,20}$/.test(id)) return null;
  const res = await getSessions({ from: 0, to: Date.now() + 86_400_000, filter: `session_id:${quoteValue(id)}`, limit: 1 }, signal);
  return res.sessions?.find((s) => s.session_id === id) ?? null;
}

function SessionDetail({ id, known, onClose }: { id: string; known: SessionRow | null; onClose: () => void }) {
  const events = useAsync((signal) => getSessionEvents(id, signal), [id]);
  // Keep the first copy we saw: the list may be reloaded or filtered while the panel is open.
  const [kept, setKept] = useState<SessionRow | null>(known);
  useEffect(() => {
    if (known) setKept(known);
  }, [known]);
  const needLookup = !kept;
  const lookup = useAsync((signal) => (needLookup ? findSession(id, signal).catch(() => null) : Promise.resolve(null)), [id, needLookup]);
  const s = kept ?? lookup.data;
  const list = events.data?.events ?? [];

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' && !e.defaultPrevented && !(e.target instanceof HTMLInputElement)) onClose();
    };
    document.addEventListener('keydown', onKey);
    return () => document.removeEventListener('keydown', onKey);
  }, [onClose]);

  // Facts the list did not give us can still be read off the events themselves.
  const first = list[0];
  const last = list[list.length - 1];
  const views = list.filter((e) => e.name === 'pageview');
  const start = s?.start ?? first?.ts;
  const end = s?.end ?? last?.ts;
  const facts: [string, React.ReactNode][] = [
    ['Started', start ? formatDateTime(start) : '–'],
    ['Duration', start && end ? (end > start ? formatSpan(end - start) : '0s') : '–'],
    ['Pageviews', s?.pageviews ?? (list.length ? views.length : '–')],
    ['Events', s?.events ?? (list.length ? list.length : '–')],
    ['Entry', <code key="e">{s?.entry_path ?? views[0]?.path ?? '–'}</code>],
    ['Exit', <code key="x">{s?.exit_path ?? views[views.length - 1]?.path ?? '–'}</code>],
  ];
  if (s) {
    facts.push(
      ['Traffic source', `${s.source || '–'}${s.channel ? ` · ${s.channel}` : ''}`],
      ...(s.referrer_host ? ([['Referrer', s.referrer_host]] as [string, React.ReactNode][]) : []),
      ['Place', [s.city, s.region, countryName(s.country)].filter(Boolean).join(', ') || '–'],
      ['Device', [s.device, s.browser, s.os].filter(Boolean).join(' · ') || '–'],
      ['Platform', s.platform || '–'],
      ['Project', `${s.site || '–'}${s.origin ? ` · source ${s.origin}` : ''}`],
      ['Visitor', <span key="v" className="ses-id">{s.visitor_id}</span>],
    );
  }

  return (
    <aside className="panel ses__detail" aria-label="Session details">
      <header className="ses__phead">
        <span className="ses__ptitle">Session <span className="ses-id">{id}</span></span>
        <span className="ses__spacer" />
        <LatencyBadge ms={events.data?.ms} stale={events.loading} />
        <button type="button" className="iconbtn" onClick={onClose} aria-label="Close session"><Icon name="x" size={14} /></button>
      </header>
      <div className="ses__detail-body">
        <div className="ses__marks">
          {s?.user_id ? <span className="ses-mark ses-mark--user" title="Signed-in user">user {s.user_id}</span> : s ? <span className="ses-mark">anonymous</span> : null}
          {s?.bounce ? <span className="ses-mark">bounce</span> : null}
          {!s && !lookup.loading && <span className="ses-mark" title="The session row was not found; these facts are read off its events">facts from events</span>}
        </div>
        <dl className="ses-facts">
          {facts.map(([k, v]) => (
            <div key={k}><dt>{k}</dt><dd>{v}</dd></div>
          ))}
        </dl>

        <h3 className="ses__h">Timeline <em>{list.length ? `${list.length} ${list.length === 1 ? 'event' : 'events'}` : ''}</em></h3>
        {events.error && !events.data ? (
          <ErrorState message={events.error} onRetry={events.reload} />
        ) : !events.data ? (
          <Loading label="Loading events" />
        ) : list.length === 0 ? (
          <Empty title="No events recorded for this session" />
        ) : (
          <Timeline events={list} />
        )}
      </div>
    </aside>
  );
}

/** `+1:05` from the start of the session. */
function offset(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, '0');
  return h ? `+${h}:${String(m).padStart(2, '0')}:${sec}` : `+${m}:${sec}`;
}

const GAP_LABEL_MS = 30_000;

function Timeline({ events }: { events: SessionEvent[] }) {
  const [open, setOpen] = useState<ReadonlySet<number>>(() => new Set());
  const t0 = events[0].ts;
  const toggle = (i: number) =>
    setOpen((prev) => {
      const next = new Set(prev);
      if (next.has(i)) next.delete(i);
      else next.add(i);
      return next;
    });
  return (
    <ol className="tl">
      {events.map((e, i) => {
        const gap = i > 0 ? e.ts - events[i - 1].ts : 0;
        const kind = e.name === 'pageview' ? 'view' : e.name === 'engage' ? 'engage' : 'custom';
        const props = e.props && typeof e.props === 'object' ? Object.entries(e.props) : [];
        const isOpen = open.has(i);
        // Gaps are drawn to scale on a square-root curve: 1 s ≈ 2 px, 1 min ≈ 16 px, 10 min ≈ 50 px.
        const labelled = gap >= GAP_LABEL_MS;
        const space = i > 0 ? Math.max(labelled ? 20 : 0, Math.min(72, Math.round(Math.sqrt(gap / 1000) * 2))) : 0;
        return (
          <li key={i} className={`tl__item tl__item--${kind}`} style={{ paddingTop: space }}>
            {labelled && <span className="tl__gap" style={{ height: space }}><i>{formatSpan(gap)} later</i></span>}
            <time className="tl__time" title={formatTs(e.ts)}>{offset(e.ts - t0)}</time>
            <span className="tl__dot" aria-hidden="true" />
            <div className="tl__main">
              <div className="tl__line">
                {kind === 'view' ? (
                  <><span className="tl__kind">pageview</span><code className="tl__path">{e.path || '–'}</code></>
                ) : kind === 'engage' ? (
                  <span className="tl__engage">engaged{e.duration_ms !== null && e.duration_ms !== undefined ? ` for ${formatSpan(e.duration_ms)}` : ''}</span>
                ) : (
                  <><EventChip name={e.name} />{e.path ? <code className="tl__where">{e.path}</code> : null}</>
                )}
                {e.value !== null && e.value !== undefined && <span className="tl__val" title="value">{formatNumber(e.value)}</span>}
                {kind !== 'engage' && e.duration_ms !== null && e.duration_ms !== undefined && <span className="tl__val" title="duration_ms">{formatSpan(e.duration_ms)}</span>}
                {props.length > 0 && (
                  <button type="button" className={`tl__props${isOpen ? ' is-open' : ''}`} aria-expanded={isOpen} onClick={() => toggle(i)}>
                    <Icon name="chevron" size={10} /> {props.length} {props.length === 1 ? 'prop' : 'props'}
                  </button>
                )}
              </div>
              {props.length > 0 && !isOpen && (
                <div className="tl__peek">
                  {props.slice(0, 3).map(([k, v]) => <span key={k}><i>{k}</i>={formatCell(v)}</span>)}
                  {props.length > 3 ? <span>…</span> : null}
                </div>
              )}
              {isOpen && <pre className="tl__json">{JSON.stringify(e.props, null, 2)}</pre>}
            </div>
          </li>
        );
      })}
    </ol>
  );
}
