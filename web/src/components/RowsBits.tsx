// Small pieces shared by the Live, Events, Logs and Sessions pages: filter-term
// editing, the event-name chip, and a few formatters that lib/format does not have.
import { formatClock } from '../lib/format';
import { quoteValue } from '../lib/vars';
import { parseRange, useTime } from '../store/time';
import './RowsBits.css';

// ------------------------------------------------------------ filter terms

/** Top-level terms of a filter: split on spaces outside quotes and parentheses. */
export function splitTerms(filter: string): string[] {
  const out: string[] = [];
  let cur = '';
  let quote = false;
  let depth = 0;
  for (let i = 0; i < filter.length; i++) {
    const ch = filter[i];
    if (ch === '\\' && quote && i + 1 < filter.length) {
      cur += ch + filter[++i];
      continue;
    }
    if (ch === '"') quote = !quote;
    else if (!quote && ch === '(') depth++;
    else if (!quote && ch === ')') depth = Math.max(0, depth - 1);
    if (ch === ' ' && !quote && depth === 0) {
      if (cur) out.push(cur);
      cur = '';
    } else cur += ch;
  }
  if (cur) out.push(cur);
  return out;
}

const isEmpty = (v: unknown) => v === null || v === undefined || v === '';

/** `field:value`, `-field:value`; an empty value becomes "is not set" / "is set". */
export function termFor(field: string, value: unknown, negate: boolean): string {
  if (isEmpty(value)) return negate ? `${field}:*` : `-${field}:*`;
  return `${negate ? '-' : ''}${field}:${quoteValue(String(value))}`;
}

/** Whether the filter already includes (`on`) or excludes (`off`) this value. */
export function termState(filter: string, field: string, value: unknown): 'on' | 'off' | null {
  const terms = splitTerms(filter);
  if (terms.includes(termFor(field, value, false))) return 'on';
  if (terms.includes(termFor(field, value, true))) return 'off';
  return null;
}

/** Add the term; if it is already there remove it; if its opposite is there replace it. */
export function toggleTerm(filter: string, field: string, value: unknown, negate: boolean): string {
  const want = termFor(field, value, negate);
  const opposite = termFor(field, value, !negate);
  const terms = splitTerms(filter);
  if (terms.includes(want)) return terms.filter((t) => t !== want).join(' ');
  return [...terms.filter((t) => t !== opposite), want].join(' ');
}

// -------------------------------------------------------------- formatting

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** `Dec 24 14:05:09.123` — a row timestamp. */
export function formatTs(ts: number): string {
  const d = new Date(ts);
  if (Number.isNaN(d.getTime())) return '–';
  return `${MONTHS[d.getMonth()]} ${String(d.getDate()).padStart(2, ' ')} ${formatClock(ts, true)}`;
}

/** `1m 05s`, `2h 03m`, `850 ms` — a compact span for timelines and session lengths. */
export function formatSpan(ms: number): string {
  if (!Number.isFinite(ms)) return '–';
  const a = Math.abs(ms);
  if (a < 1000) return `${Math.round(a)} ms`;
  const s = Math.round(a / 1000);
  if (s < 60) return `${s}s`;
  if (s < 3600) return `${Math.floor(s / 60)}m ${String(s % 60).padStart(2, '0')}s`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ${String(Math.floor((s % 3600) / 60)).padStart(2, '0')}m`;
  return `${Math.floor(s / 86400)}d ${Math.floor((s % 86400) / 3600)}h`;
}

let regionNames: Intl.DisplayNames | null | undefined;

/** `IN` → `India`; falls back to the code. */
export function countryName(code: string | null | undefined): string {
  if (!code) return '';
  if (regionNames === undefined) {
    try {
      regionNames = new Intl.DisplayNames(['en'], { type: 'region' });
    } catch {
      regionNames = null;
    }
  }
  try {
    return regionNames?.of(code.toUpperCase()) ?? code;
  } catch {
    return code;
  }
}

export function place(city: unknown, country: unknown): string {
  const c = typeof city === 'string' ? city : '';
  const k = typeof country === 'string' ? country : '';
  return c && k ? `${c}, ${k}` : c || countryName(k);
}

/** The window to ask for right now: a live relative range is re-resolved against the clock. */
export function freshWindow(): { from: number; to: number } {
  const s = useTime.getState();
  const dur = s.range && s.live ? parseRange(s.range) : null;
  if (dur) {
    const now = Date.now();
    return { from: now - dur, to: now };
  }
  return { from: s.from, to: s.to };
}

// ------------------------------------------------------------------- chips

/** WebSocket state: connecting / live / reconnecting (the helper in api/live.ts retries by itself). */
export function ConnBadge({ status, paused = false, liveLabel = 'Live' }: { status: 'connecting' | 'open' | 'closed'; paused?: boolean; liveLabel?: string }) {
  const kind = status === 'open' && paused ? 'paused' : status;
  return (
    <span className={`conn conn--${kind}`} role="status">
      <i aria-hidden="true" />
      {status === 'open' ? (paused ? 'Paused' : liveLabel) : status === 'connecting' ? 'Connecting' : 'Reconnecting'}
    </span>
  );
}

/** Event name: pageviews recede, `engage` pings recede further, custom events stand out. */
export function EventChip({ name }: { name: unknown }) {
  const n = typeof name === 'string' && name ? name : '–';
  const kind = n === 'pageview' ? 'pageview' : n === 'engage' ? 'engage' : 'custom';
  return <span className={`evchip evchip--${kind}`} title={n}>{n}</span>;
}
