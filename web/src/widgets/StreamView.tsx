// Live tail over the WebSocket (API.md §8). A tail, not a log: keeps the newest rows only.
import { useEffect, useRef, useState } from 'react';
import { subscribeTail, type LiveStatus } from '../api/live';
import type { TailItem } from '../api/types';
import { Icon } from '../components/Icon';
import { formatCell, formatClock } from '../lib/format';

const KEEP = 200;

// Fields worth a column, per dataset. Anything else falls back to "every scalar field".
const PREFERRED: Record<string, string[]> = {
  events: ['name', 'path', 'country', 'city', 'device', 'browser', 'source'],
  logs: ['level', 'service', 'message'],
  requests: ['method', 'route', 'status', 'duration_ms', 'service'],
  metrics: ['name', 'value', 'host', 'service'],
  checks: ['monitor', 'ok', 'status', 'latency_ms', 'error'],
  sessions: ['entry_path', 'country', 'device', 'source', 'pageviews'],
};

function fieldsOf(dataset: string, item: TailItem): string[] {
  const pref = PREFERRED[dataset];
  if (pref) return pref.filter((k) => k in item);
  return Object.keys(item).filter((k) => k !== 'ts' && !k.endsWith('_id') && (item[k] === null || typeof item[k] !== 'object')).slice(0, 7);
}

const tone = (key: string, v: unknown): string => {
  if (key === 'level') return v === 'error' ? 'bad' : v === 'warn' ? 'warn' : '';
  if (key === 'status' && typeof v === 'number') return v >= 500 ? 'bad' : v >= 400 ? 'warn' : '';
  if (key === 'ok') return v === 0 || v === false ? 'bad' : '';
  return '';
};

export interface StreamViewProps {
  dataset: string;
  filter: string;
}

export function StreamView({ dataset, filter }: StreamViewProps) {
  const [rows, setRows] = useState<{ id: number; item: TailItem }[]>([]);
  const [status, setStatus] = useState<LiveStatus>('connecting');
  const [paused, setPaused] = useState(false);
  const pausedRef = useRef(paused);
  pausedRef.current = paused;
  const seq = useRef(0);
  const [missed, setMissed] = useState(0);

  useEffect(() => {
    setRows([]);
    setMissed(0);
    return subscribeTail(
      dataset,
      filter,
      (t) => {
        if (!Array.isArray(t.items) || !t.items.length) return;
        if (pausedRef.current) {
          setMissed((m) => m + t.items.length);
          return;
        }
        const fresh = t.items.map((item) => ({ id: seq.current++, item })).reverse();
        setRows((prev) => [...fresh, ...prev].slice(0, KEEP));
      },
      setStatus,
    );
  }, [dataset, filter]);

  const cols = rows.length ? fieldsOf(dataset, rows[0].item) : [];

  return (
    <div className="stream">
      <div className="stream__bar">
        <span className={`stream__status stream__status--${status}`}>
          <i aria-hidden="true" />
          {status === 'open' ? (paused ? 'Paused' : 'Tailing') : status === 'connecting' ? 'Connecting' : 'Disconnected: retrying'}
        </span>
        <code className="stream__what">{dataset}{filter ? ` · ${filter}` : ''}</code>
        {paused && missed > 0 && <span className="stream__missed">{missed.toLocaleString('en-US')} skipped</span>}
        <button
          type="button"
          className="iconbtn"
          onClick={() => {
            setPaused((p) => !p);
            setMissed(0);
          }}
          aria-label={paused ? 'Resume' : 'Pause'}
          title={paused ? 'Resume' : 'Pause'}
        >
          <Icon name={paused ? 'play' : 'pause'} size={13} />
        </button>
      </div>
      {rows.length === 0 ? (
        <div className="stream__empty">
          {status === 'open' ? 'Waiting for rows that match…' : status === 'connecting' ? 'Opening the live connection…' : 'The live connection is down. Reconnecting automatically.'}
        </div>
      ) : (
        <ol className="stream__rows">
          {rows.map(({ id, item }) => (
            <li key={id} className="stream__row">
              <time>{formatClock(item.ts, true)}</time>
              {cols.map((k, i) => {
                const v = item[k];
                if (v === null || v === undefined || v === '') return null;
                const t = tone(k, v);
                return (
                  <span key={k} className={`stream__cell${i === 0 ? ' stream__cell--lead' : ''}${t ? ` stream__cell--${t}` : ''}`} title={k}>
                    {formatCell(v)}
                  </span>
                );
              })}
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}
