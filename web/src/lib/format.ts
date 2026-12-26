// Number, unit and time formatting. Everything that prints a number goes through here.
import type { Unit } from '../api/types';

export const UNITS: { value: Unit; label: string }[] = [
  { value: '', label: 'None' },
  { value: 'short', label: 'Short (1.2k)' },
  { value: 'ms', label: 'Duration (ms)' },
  { value: 'bytes', label: 'Bytes' },
  { value: '%', label: 'Percent' },
  { value: '/s', label: 'Per second' },
];

const DASH = '–';

function trimZeros(s: string): string {
  return s.includes('.') ? s.replace(/\.?0+$/, '') : s;
}

function fixed(v: number, decimals: number | null | undefined, auto: number): string {
  return decimals === null || decimals === undefined ? trimZeros(v.toFixed(auto)) : v.toFixed(decimals);
}

/** Significant-figure friendly default: 0.0123, 1.23, 12.3, 123, 1,234 */
export function formatNumber(v: number, decimals?: number | null): string {
  if (decimals !== null && decimals !== undefined) {
    return v.toLocaleString('en-US', { minimumFractionDigits: decimals, maximumFractionDigits: decimals });
  }
  const a = Math.abs(v);
  if (a === 0) return '0';
  if (a >= 1000) return v.toLocaleString('en-US', { maximumFractionDigits: 0 });
  if (a >= 100) return trimZeros(v.toFixed(1));
  if (a >= 1) return trimZeros(v.toFixed(2));
  if (a >= 0.01) return trimZeros(v.toFixed(3));
  return trimZeros(v.toPrecision(2));
}

/** 1.2k, 3.4M, 5.6B */
export function formatShort(v: number, decimals?: number | null): string {
  const a = Math.abs(v);
  if (a < 1000) return fixed(v, decimals, a >= 100 || Number.isInteger(v) ? 0 : a >= 10 ? 1 : 2);
  const steps: [number, string][] = [[1e12, 'T'], [1e9, 'B'], [1e6, 'M'], [1e3, 'k']];
  for (const [n, suffix] of steps) {
    if (a >= n) {
      const x = v / n;
      return fixed(x, decimals, Math.abs(x) >= 100 ? 0 : Math.abs(x) >= 10 ? 1 : 2) + suffix;
    }
  }
  return String(v);
}

/** Milliseconds, scaled up to s / min / h as they grow. */
export function formatDuration(ms: number, decimals?: number | null): string {
  const a = Math.abs(ms);
  if (a < 1) return a === 0 ? '0 ms' : `${fixed(ms, decimals, 2)} ms`;
  if (a < 1000) return `${fixed(ms, decimals, a < 10 ? 2 : a < 100 ? 1 : 0)} ms`;
  if (a < 60_000) return `${fixed(ms / 1000, decimals, 2)} s`;
  if (a < 3_600_000) return `${fixed(ms / 60_000, decimals, 1)} min`;
  if (a < 86_400_000) return `${fixed(ms / 3_600_000, decimals, 1)} h`;
  return `${fixed(ms / 86_400_000, decimals, 1)} d`;
}

export function formatBytes(b: number, decimals?: number | null): string {
  const a = Math.abs(b);
  const units = ['B', 'kB', 'MB', 'GB', 'TB', 'PB'];
  let i = 0;
  let x = b;
  while (Math.abs(x) >= 1024 && i < units.length - 1) {
    x /= 1024;
    i++;
  }
  return `${fixed(x, decimals, a < 1024 ? 0 : Math.abs(x) >= 100 ? 0 : Math.abs(x) >= 10 ? 1 : 2)} ${units[i]}`;
}

/** Format a measured value in a display unit. `%` values are already percentages (42 → 42%). */
export function formatValue(v: number | null | undefined, unit: Unit | undefined = '', decimals?: number | null): string {
  if (v === null || v === undefined || Number.isNaN(v)) return DASH;
  if (!Number.isFinite(v)) return v > 0 ? '∞' : '-∞';
  switch (unit) {
    case 'ms':
      return formatDuration(v, decimals);
    case 'bytes':
      return formatBytes(v, decimals);
    case '%':
      return `${fixed(v, decimals, Math.abs(v) >= 100 ? 0 : Math.abs(v) >= 10 ? 1 : 2)}%`;
    case 'short':
      return formatShort(v, decimals);
    case '/s':
      return `${formatNumber(v, decimals)}/s`;
    default:
      return formatNumber(v, decimals);
  }
}

/** Compact form for axis ticks. */
export function formatAxis(v: number, unit: Unit | undefined = ''): string {
  if (unit === 'ms' || unit === 'bytes' || unit === '%' || unit === '/s') return formatValue(v, unit);
  return Math.abs(v) >= 10_000 ? formatShort(v) : formatNumber(v);
}

/** A fraction 0..1 as a percentage: 0.9993 → 99.93% */
export function formatRatio(r: number | null | undefined, decimals = 1): string {
  if (r === null || r === undefined || Number.isNaN(r)) return DASH;
  return `${(r * 100).toFixed(decimals)}%`;
}

/** Server latency, the way the badge prints it. */
export function formatLatency(ms: number): string {
  if (ms < 10) return `${ms.toFixed(ms < 1 ? 2 : 1)} ms`;
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(2)} s`;
}

export interface Delta {
  /** Relative change, e.g. 0.12 for +12%. null when there is no baseline. */
  ratio: number | null;
  abs: number;
  dir: 'up' | 'down' | 'flat';
  text: string;
}

export function delta(value: number | null | undefined, prev: number | null | undefined): Delta | null {
  if (value === null || value === undefined || prev === null || prev === undefined) return null;
  const abs = value - prev;
  const dir = abs > 0 ? 'up' : abs < 0 ? 'down' : 'flat';
  if (prev === 0) return { ratio: null, abs, dir, text: abs === 0 ? '0%' : 'new' };
  const ratio = abs / Math.abs(prev);
  const pct = Math.abs(ratio * 100);
  const text = `${abs > 0 ? '+' : abs < 0 ? '−' : ''}${pct >= 1000 ? formatShort(pct) : pct.toFixed(pct >= 100 ? 0 : 1)}%`;
  return { ratio, abs, dir, text };
}

const pad = (n: number) => String(n).padStart(2, '0');
const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** `Dec 24, 14:05:09` (local time). */
export function formatDateTime(ts: number, withSeconds = true): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return DASH;
  const t = `${pad(d.getHours())}:${pad(d.getMinutes())}${withSeconds ? `:${pad(d.getSeconds())}` : ''}`;
  const y = d.getFullYear() === new Date().getFullYear() ? '' : ` ${d.getFullYear()}`;
  return `${MONTHS[d.getMonth()]} ${d.getDate()}${y}, ${t}`;
}

/** Time of day with milliseconds, for tails. */
export function formatClock(ts: number, ms = false): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return DASH;
  return `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}${ms ? `.${String(d.getMilliseconds()).padStart(3, '0')}` : ''}`;
}

/** Label for a bucket start, with as much precision as the bucket size needs. */
export function formatBucket(ts: number, intervalMs: number): string {
  const d = new Date(ts);
  if (intervalMs >= 86_400_000) return `${MONTHS[d.getMonth()]} ${d.getDate()}, ${d.getFullYear()}`;
  return formatDateTime(ts, intervalMs < 60_000);
}

export function formatWindow(from: number, to: number): string {
  return `${formatDateTime(from, false)} → ${formatDateTime(to, false)}`;
}

export function formatAgo(ts: number | null | undefined, now = Date.now()): string {
  if (!ts) return 'never';
  const s = Math.max(0, Math.round((now - ts) / 1000));
  if (s < 5) return 'just now';
  if (s < 60) return `${s}s ago`;
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  if (s < 86400 * 30) return `${Math.floor(s / 86400)}d ago`;
  return formatDateTime(ts, false);
}

/** `datetime-local` input value ↔ epoch ms, in local time. */
export function toLocalInput(ts: number): string {
  const d = new Date(ts);
  return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())}T${pad(d.getHours())}:${pad(d.getMinutes())}`;
}
export function fromLocalInput(v: string): number | null {
  const t = new Date(v).getTime();
  return Number.isNaN(t) ? null : t;
}

export function formatCell(v: unknown): string {
  if (v === null || v === undefined) return DASH;
  if (typeof v === 'number') return Number.isInteger(v) ? v.toLocaleString('en-US') : formatNumber(v);
  if (typeof v === 'object') return JSON.stringify(v);
  return String(v);
}
