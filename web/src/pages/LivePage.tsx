// Live: what is happening right now. Everything on this page comes over the
// WebSocket (API.md §8): one `stats` frame a second, plus a `tail` of events.
import { memo, useEffect, useMemo, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { subscribeStats, subscribeTail, type LiveStatus } from '../api/live';
import type { LiveStats, TailItem } from '../api/types';
import { BarList } from '../components/charts/BarList';
import { Sparkline } from '../components/charts/Sparkline';
import { FilterInput } from '../components/FilterInput';
import { Icon } from '../components/Icon';
import { LiveMap } from '../components/LiveMap';
import { ConnBadge, countryName, EventChip, place } from '../components/RowsBits';
import { Empty, Loading } from '../components/States';
import { formatClock, formatNumber } from '../lib/format';
import { useDebounced, useSchema } from '../lib/hooks';
import { tipProps } from '../lib/tip';
import './LivePage.css';

const HISTORY = 60;
const FEED_KEEP = 200;
const SECONDS = 60;

interface History {
  visitors: number[];
  sessions: number[];
  eps: number[];
  rps: number[];
  lps: number[];
}
const NO_HISTORY: History = { visitors: [], sessions: [], eps: [], rps: [], lps: [] };

export default function LivePage() {
  const [stats, setStats] = useState<LiveStats | null>(null);
  const [status, setStatus] = useState<LiveStatus>('connecting');
  const [history, setHistory] = useState<History>(NO_HISTORY);

  useEffect(
    () =>
      subscribeStats(
        null,
        (s) => {
          setStats(s);
          setHistory((h) => ({
            visitors: [...h.visitors, s.visitors].slice(-HISTORY),
            sessions: [...h.sessions, s.sessions].slice(-HISTORY),
            eps: [...h.eps, s.eps].slice(-HISTORY),
            rps: [...h.rps, s.rps].slice(-HISTORY),
            lps: [...h.lps, s.lps].slice(-HISTORY),
          }));
        },
        setStatus,
      ),
    [],
  );

  const pages = useMemo(() => (stats?.pages ?? []).slice(0, 6).map((p) => ({ label: p.path || '(none)', value: p.visitors })), [stats?.pages]);
  const countries = useMemo(
    () => (stats?.countries ?? []).slice(0, 6).map((c) => ({ label: c.country ? `${countryName(c.country)} · ${c.country}` : '(unknown)', value: c.visitors })),
    [stats?.countries],
  );
  const sources = useMemo(() => (stats?.sources ?? []).slice(0, 6).map((s) => ({ label: s.source || '(none)', value: s.visitors })), [stats?.sources]);
  const devices = useMemo(() => (stats?.devices ?? []).slice(0, 6).map((d) => ({ label: d.device || '(unknown)', value: d.visitors })), [stats?.devices]);
  const points = useMemo(() => stats?.points ?? [], [stats?.points]);
  const stale = status !== 'open';

  return (
    <div className="page live">
      <header className="page__head">
        <div>
          <h1 className="page__title">Live</h1>
          <p className="page__sub">Who is here right now. Visitors and sessions count the last 5 minutes; rates are 10-second averages.</p>
        </div>
        <div className="page__actions">
          {stats && <span className="live__asof">frame {formatClock(stats.t)}</span>}
          <ConnBadge status={status} />
        </div>
      </header>

      {!stats ? (
        <div className="panel live__wait">
          {status === 'closed' ? <Empty title="The live connection is down" hint="Reconnecting automatically." /> : <Loading label="Waiting for the first frame" />}
        </div>
      ) : (
        <div className={stale ? 'live__stale' : undefined}>
          <div className="live__top">
            <section className="panel live__hero">
              <span className="live__label"><i className="live__beat" aria-hidden="true" /> Visitors online</span>
              <span className="live__big"><AnimatedNumber value={stats.visitors} /></span>
              <Sparkline className="live__hero-spark" values={history.visitors} height={34} endDot />
              <span className="live__sub">active in the last 5 minutes</span>
            </section>
            <Tile label="Active sessions" value={stats.sessions} history={history.sessions} sub="last 5 minutes" />
            <Tile label="Events / s" value={stats.eps} decimals={1} history={history.eps} sub="10 s average" />
            <Tile label="Requests / s" value={stats.rps} decimals={1} history={history.rps} sub="10 s average" color="var(--series-3)" />
            <Tile label="Log lines / s" value={stats.lps} decimals={1} history={history.lps} sub="10 s average" color="var(--series-7)" />
          </div>

          <section className="panel live__strip">
            <header className="panel__head">
              <h2 className="panel__title">Events per second</h2>
              <span className="panel__sub">the last {SECONDS} seconds</span>
            </header>
            <SecondsStrip t={stats.t} perSec={stats.per_sec ?? []} />
          </section>

          <div className="live__mid">
            <section className="panel live__map">
              <header className="panel__head">
                <h2 className="panel__title">Where they are</h2>
                <span className="panel__sub">visitors by place</span>
              </header>
              <div className="live__map-body"><LiveMap points={points} label="visitors" /></div>
            </section>
            <div className="live__lists">
              <ListPanel title="Top pages" sub="visitors"><BarList items={pages} dense /></ListPanel>
              <ListPanel title="Countries" sub="visitors"><BarList items={countries} dense share /></ListPanel>
              <ListPanel title="Traffic sources" sub="visitors"><BarList items={sources} dense /></ListPanel>
              <ListPanel title="Devices" sub="visitors"><BarList items={devices} dense share /></ListPanel>
            </div>
          </div>
        </div>
      )}

      <Feed />
    </div>
  );
}

function ListPanel({ title, sub, children }: { title: string; sub: string; children: React.ReactNode }) {
  return (
    <section className="panel live__list">
      <header className="panel__head">
        <h2 className="panel__title">{title}</h2>
        <span className="panel__sub">{sub}</span>
      </header>
      <div className="live__list-body">{children}</div>
    </section>
  );
}

function Tile({ label, value, decimals = 0, history, sub, color }: { label: string; value: number; decimals?: number; history: number[]; sub: string; color?: string }) {
  return (
    <section className="panel live__tile">
      <span className="live__label">{label}</span>
      <span className="live__num"><AnimatedNumber value={value} decimals={decimals} /></span>
      <Sparkline className="live__tile-spark" values={history} height={26} color={color} endDot />
      <span className="live__sub">{sub}</span>
    </section>
  );
}

/** Tweens towards `value` so a change reads as movement, not a flicker. */
function AnimatedNumber({ value, decimals = 0 }: { value: number; decimals?: number }) {
  const [shown, setShown] = useState(value);
  const from = useRef(value);
  const cur = useRef(value);
  useEffect(() => {
    if (!Number.isFinite(value)) return;
    if (window.matchMedia?.('(prefers-reduced-motion: reduce)').matches) {
      cur.current = value;
      setShown(value);
      return;
    }
    from.current = cur.current;
    const start = performance.now();
    const dur = 600;
    let raf = 0;
    const step = (now: number) => {
      const k = Math.min(1, (now - start) / dur);
      const eased = 1 - (1 - k) ** 3;
      cur.current = from.current + (value - from.current) * eased;
      setShown(cur.current);
      if (k < 1) raf = requestAnimationFrame(step);
    };
    raf = requestAnimationFrame(step);
    return () => cancelAnimationFrame(raf);
  }, [value]);
  return <>{formatNumber(decimals ? shown : Math.round(shown), decimals)}</>;
}

/**
 * One bar per second, keyed by its second, on a track that slides left by one bar
 * each time a frame arrives — so the strip scrolls instead of redrawing.
 */
const SecondsStrip = memo(function SecondsStrip({ t, perSec }: { t: number; perSec: number[] }) {
  const latest = Math.floor(t / 1000);
  const anchor = useRef({ base: latest - (SECONDS - 1), prev: latest });
  // After a gap (hidden tab, reconnect) start a fresh track instead of sliding across the gap.
  if (latest - anchor.current.prev > 3 || latest < anchor.current.prev) anchor.current = { base: latest - (SECONDS - 1), prev: latest };
  else anchor.current.prev = latest;
  const base = anchor.current.base;

  const vals = perSec.slice(-SECONDS);
  const first = latest - vals.length + 1;
  const max = Math.max(1, ...vals);
  const sum = vals.reduce((a, b) => a + b, 0);
  const unit = 100 / SECONDS;

  return (
    <div className="strip60">
      <div className="strip60__axis" aria-hidden="true">
        <span>{max}</span>
        <span>0</span>
      </div>
      <div className="strip60__view" role="img" aria-label={`Events in each of the last ${SECONDS} seconds; ${sum} in total, peak ${max}`}>
        <div key={base} className="strip60__track" style={{ transform: `translateX(${-(latest - (SECONDS - 1) - base) * unit}%)` }}>
          {vals.map((v, i) => {
            const sec = first + i;
            return (
              <div
                key={sec}
                className="strip60__slot"
                style={{ left: `${(sec - base) * unit}%`, width: `${unit}%` }}
                {...tipProps(formatClock(sec * 1000), () => [{ color: 'var(--series-1)', value: String(v), name: v === 1 ? 'event' : 'events' }])}
              >
                <i style={{ height: `${v > 0 ? Math.max(3, (v / max) * 100) : 0}%` }} />
              </div>
            );
          })}
        </div>
      </div>
      <div className="strip60__foot" aria-hidden="true">
        <span>{SECONDS} s ago</span>
        <span>{sum.toLocaleString('en-US')} events · peak {max}/s</span>
        <span>now</span>
      </div>
    </div>
  );
});

// --------------------------------------------------------------------- feed

interface FeedRow {
  id: number;
  item: TailItem;
}

const str = (v: unknown): string => (typeof v === 'string' ? v : v === null || v === undefined ? '' : String(v));

function Feed() {
  const { schema } = useSchema();
  const dataset = schema?.datasets.find((d) => d.name === 'events') ?? null;
  const [text, setText] = useState('');
  const filter = useDebounced(text.trim(), 400);
  const [rows, setRows] = useState<FeedRow[]>([]);
  const [status, setStatus] = useState<LiveStatus>('connecting');
  const [held, setHeld] = useState(0);
  const [paused, setPaused] = useState(false);
  const pausedRef = useRef(false);
  const buffer = useRef<FeedRow[]>([]);
  const seq = useRef(0);

  useEffect(() => {
    setRows([]);
    buffer.current = [];
    setHeld(0);
    // The list unmounts while it is empty, so a hover-pause would never be released.
    pausedRef.current = false;
    setPaused(false);
    return subscribeTail(
      'events',
      filter,
      (t) => {
        if (!Array.isArray(t.items) || !t.items.length) return;
        // Frames list rows oldest first; the feed shows newest on top.
        const fresh = t.items.map((item) => ({ id: seq.current++, item })).reverse();
        if (pausedRef.current) {
          buffer.current = [...fresh, ...buffer.current].slice(0, FEED_KEEP);
          setHeld((n) => n + fresh.length);
          return;
        }
        setRows((prev) => [...fresh, ...prev].slice(0, FEED_KEEP));
      },
      setStatus,
    );
  }, [filter]);

  const pause = (on: boolean) => {
    if (pausedRef.current === on) return;
    pausedRef.current = on;
    setPaused(on);
    if (!on) {
      const buffered = buffer.current;
      buffer.current = [];
      setHeld(0);
      if (buffered.length) setRows((prev) => [...buffered, ...prev].slice(0, FEED_KEEP));
    }
  };

  return (
    <section className="panel live__feed">
      <header className="live__feed-head">
        <h2 className="panel__title">Event feed</h2>
        <ConnBadge status={status} paused={paused} liveLabel="Tailing" />
        {paused && <span className="live__held">{held > 0 ? `${held.toLocaleString('en-US')} new while paused` : 'paused while you hover'}</span>}
        <FilterInput className="live__feed-filter" value={text} onChange={setText} dataset={dataset} placeholder="Filter the feed…  e.g. name:search country:IN" ariaLabel="Filter the event feed" />
      </header>
      <div className="feed__cols" aria-hidden="true">
        <span>Time</span><span>Event</span><span>Path</span><span>Place</span><span>Device</span><span>Source</span>
      </div>
      {rows.length === 0 ? (
        <div className="live__feed-empty">
          {status === 'open' ? (filter ? 'Waiting for events that match…' : 'Waiting for events…') : status === 'connecting' ? 'Opening the live connection…' : 'The live connection is down. Reconnecting automatically.'}
        </div>
      ) : (
        <ol className="feed" onPointerEnter={() => pause(true)} onPointerLeave={() => pause(false)}>
          {rows.map(({ id, item }) => {
            const session = str(item.session_id);
            const cells = (
              <>
                <time>{formatClock(item.ts, true)}</time>
                <span><EventChip name={item.name} /></span>
                <span className="feed__path" title={str(item.path)}>{str(item.path) || '–'}</span>
                <span title={[str(item.city), str(item.region), countryName(str(item.country))].filter(Boolean).join(', ')}>{place(item.city, item.country) || '–'}</span>
                <span>{[str(item.device), str(item.browser)].filter(Boolean).join(' · ') || '–'}</span>
                <span>{str(item.source) || '–'}</span>
              </>
            );
            return (
              <li key={id}>
                {session ? (
                  <Link className="feed__row" to={`/sessions?session=${encodeURIComponent(session)}`} title="Open this visitor's session">
                    {cells}
                    <Icon name="back" size={11} className="feed__go" />
                  </Link>
                ) : (
                  <div className="feed__row">{cells}</div>
                )}
              </li>
            );
          })}
        </ol>
      )}
    </section>
  );
}
