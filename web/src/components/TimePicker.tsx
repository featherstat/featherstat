// Global time controls, bound to the time store: range picker (presets + absolute),
// zoom-out, and the live / refresh-rate control.
import { useEffect, useState } from 'react';
import { formatWindow, fromLocalInput, toLocalInput } from '../lib/format';
import { isTicking, parseRange, RANGE_PRESETS, REFRESH_OPTIONS, useTime } from '../store/time';
import { Icon } from './Icon';
import { Popover } from './Overlay';

const RANGE_LABEL: Record<string, string> = {
  '5m': 'Past 5 minutes', '15m': 'Past 15 minutes', '1h': 'Past 1 hour', '4h': 'Past 4 hours', '24h': 'Past 24 hours',
  '2d': 'Past 2 days', '7d': 'Past 7 days', '30d': 'Past 30 days', '90d': 'Past 90 days',
};

export const rangeLabel = (range: string): string => RANGE_LABEL[range] ?? `Past ${range}`;

const refreshLabel = (ms: number) => (ms === 0 ? 'Off' : `${ms / 1000}s`);

/** Range picker: presets as rows, custom absolute range in the footer, quick preset strip on wide screens. */
export function TimePicker() {
  const range = useTime((s) => s.range);
  const from = useTime((s) => s.from);
  const to = useTime((s) => s.to);
  const setRange = useTime((s) => s.setRange);
  const setAbsolute = useTime((s) => s.setAbsolute);
  const [a, setA] = useState(toLocalInput(from));
  const [b, setB] = useState(toLocalInput(to));
  const [custom, setCustom] = useState('');

  const fromMs = fromLocalInput(a);
  const toMs = fromLocalInput(b);
  const valid = fromMs !== null && toMs !== null && toMs > fromMs;

  return (
    <div className="timepicker">
      <div className="timepicker__quick" role="group" aria-label="Quick ranges">
        {RANGE_PRESETS.map((p) => (
          <button key={p} type="button" className={`timepicker__q${range === p ? ' is-on' : ''}`} onClick={() => setRange(p)} title={rangeLabel(p)}>
            {p}
          </button>
        ))}
      </div>
      <Popover
        align="end"
        className="timepicker__panel"
        trigger={({ toggle, open }) => (
          <button
            type="button"
            className={`btn timepicker__btn${open ? ' is-open' : ''}`}
            onClick={() => {
              setA(toLocalInput(from));
              setB(toLocalInput(to));
              toggle();
            }}
            aria-haspopup="dialog"
            aria-expanded={open}
          >
            <Icon name="clock" size={14} />
            <span className="timepicker__label">{range ? rangeLabel(range) : formatWindow(from, to)}</span>
            <Icon name="chevron" size={12} />
          </button>
        )}
      >
        {(close) => (
          <div>
            <ul className="timepicker__presets">
              {RANGE_PRESETS.map((p) => (
                <li key={p}>
                  <button
                    type="button"
                    className={`timepicker__row${range === p ? ' is-on' : ''}`}
                    onClick={() => {
                      setRange(p);
                      close();
                    }}
                  >
                    <span className="timepicker__check">{range === p && <Icon name="check" size={16} />}</span>
                    <span>{rangeLabel(p)}</span>
                    <kbd>{p}</kbd>
                  </button>
                </li>
              ))}
            </ul>
            <form
              className="timepicker__custom"
              onSubmit={(e) => {
                e.preventDefault();
                const rel = custom.trim();
                if (rel && parseRange(rel)) {
                  setRange(rel);
                  setCustom('');
                  close();
                } else if (valid) {
                  setAbsolute(fromMs!, toMs!);
                  close();
                }
              }}
            >
              <span className="timepicker__h">Custom range</span>
              <label className="timepicker__f">
                <span>From</span>
                <input className="input input--mono" type="datetime-local" value={a} max={b} onChange={(e) => setA(e.target.value)} />
              </label>
              <label className="timepicker__f">
                <span>To</span>
                <input className="input input--mono" type="datetime-local" value={b} min={a} onChange={(e) => setB(e.target.value)} />
              </label>
              <label className="timepicker__f">
                <span>Or last</span>
                <input className="input input--mono" type="text" placeholder="e.g. 45m, 6h, 14d" value={custom} onChange={(e) => setCustom(e.target.value)} />
              </label>
              <button type="submit" className="btn btn--primary btn--sm" disabled={!valid && !parseRange(custom.trim())}>
                Apply
              </button>
            </form>
          </div>
        )}
      </Popover>
    </div>
  );
}

/** Appears once there is something to go back to; also widens an absolute window. */
export function ZoomOutButton() {
  const depth = useTime((s) => s.zoomStack.length);
  const absolute = useTime((s) => s.range === null);
  const zoomOut = useTime((s) => s.zoomOut);
  if (!depth && !absolute) return null;
  return (
    <button type="button" className="btn" onClick={zoomOut} title={depth ? 'Back to the previous time range' : 'Zoom out 2×'}>
      <Icon name="zoomout" size={14} />
      <span>{depth ? 'Zoom back' : 'Zoom out'}</span>
    </button>
  );
}

/** Live / paused toggle with the refresh rate. */
export function RefreshControl() {
  const live = useTime((s) => s.live);
  const refreshMs = useTime((s) => s.refreshMs);
  const range = useTime((s) => s.range);
  const setLive = useTime((s) => s.setLive);
  const setRefreshMs = useTime((s) => s.setRefreshMs);
  const refresh = useTime((s) => s.refresh);
  const ticking = isTicking({ live, refreshMs, range });

  return (
    <div className={`refresh${ticking ? ' is-live' : ''}`}>
      <button
        type="button"
        className="refresh__toggle"
        onClick={() => setLive(!ticking)}
        aria-pressed={ticking}
        title={ticking ? 'Pause live updates' : range ? 'Resume live updates' : 'Go live (returns to a relative range)'}
      >
        {ticking ? <span className="refresh__dot" aria-hidden="true" /> : <Icon name="pause" size={12} />}
        <span>{ticking ? 'Live' : 'Paused'}</span>
      </button>
      <label className="refresh__rate" title="Refresh every">
        <span className="sr-only">Refresh rate</span>
        <select
          value={refreshMs}
          onChange={(e) => {
            const ms = Number(e.target.value);
            setRefreshMs(ms);
            if (ms > 0 && !live && range) setLive(true);
          }}
        >
          {REFRESH_OPTIONS.map((ms) => <option key={ms} value={ms}>{refreshLabel(ms)}</option>)}
        </select>
      </label>
      <button type="button" className="refresh__now" onClick={refresh} title="Refresh now" aria-label="Refresh now">
        <Icon name="refresh" size={13} />
      </button>
    </div>
  );
}

/**
 * Drives the store: re-resolves the window every `refreshMs` while live, pauses while
 * the tab is hidden and catches up when it becomes visible again. Mount once.
 */
export function useTimeTicker(): void {
  const live = useTime((s) => s.live);
  const refreshMs = useTime((s) => s.refreshMs);
  const range = useTime((s) => s.range);
  useEffect(() => {
    if (!isTicking({ live, refreshMs, range })) return;
    let timer: number | null = null;
    const start = () => {
      if (timer === null) timer = window.setInterval(() => useTime.getState().refresh(), refreshMs);
    };
    const stop = () => {
      if (timer !== null) clearInterval(timer);
      timer = null;
    };
    const onVis = () => {
      if (document.hidden) stop();
      else {
        useTime.getState().refresh();
        start();
      }
    };
    if (!document.hidden) start();
    document.addEventListener('visibilitychange', onVis);
    return () => {
      stop();
      document.removeEventListener('visibilitychange', onVis);
    };
  }, [live, refreshMs, range]);
}
