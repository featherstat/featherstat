import { formatLatency } from '../lib/format';

/** Above this the badge turns amber — the product's promise is single-digit milliseconds. */
export const SLOW_MS = 10;

export interface LatencyBadgeProps {
  /** Server-reported time of the last answer (`meta.ms` or a response's `ms`). */
  ms: number | null | undefined;
  /** How it was answered (`meta.source`): cache, cache+tail, rollup:1h, raw… */
  source?: string;
  rows?: number;
  /** Dim the badge while a refresh is in flight. */
  stale?: boolean;
  className?: string;
}

export function LatencyBadge({ ms, source, rows, stale, className }: LatencyBadgeProps) {
  if (ms === null || ms === undefined || Number.isNaN(ms)) return null;
  const slow = ms > SLOW_MS;
  const title = [
    `Answered by the server in ${ms.toFixed(2)} ms`,
    source ? `source: ${source}` : '',
    rows !== undefined ? `${rows.toLocaleString('en-US')} rows` : '',
  ]
    .filter(Boolean)
    .join(' · ');
  // "12 ms" → number and unit, so a cramped widget header can drop the unit.
  const [text, unit] = formatLatency(ms).split(' ');
  return (
    <span className={`latency${slow ? ' latency--slow' : ''}${stale ? ' latency--stale' : ''}${className ? ` ${className}` : ''}`} title={title}>
      {slow && <span className="latency__mark" aria-hidden="true">!</span>}
      {text}
      {unit && <span className="latency__unit"> {unit}</span>}
    </span>
  );
}
