// 48 half-hour slots for the last 24h; each bar is the fraction of successful probes.
import { formatRatio } from '../../lib/format';
import { tipProps } from '../../lib/tip';

export interface UptimeBarsProps {
  /** Oldest first; `null` = no data for that slot. */
  bars: (number | null)[];
  /** Length of one slot in ms (30 min by default). */
  slotMs?: number;
  /** End of the last slot; defaults to now. */
  endsAt?: number;
  height?: number;
}

const cls = (v: number | null) =>
  v === null ? 'none' : v >= 0.999 ? 'up' : v >= 0.95 ? 'degraded' : v > 0 ? 'partial' : 'down';
const word = (v: number | null) =>
  v === null ? 'No data' : v >= 0.999 ? 'Up' : v > 0 ? 'Partial outage' : 'Down';

export function UptimeBars({ bars, slotMs = 30 * 60_000, endsAt, height = 22 }: UptimeBarsProps) {
  const end = endsAt ?? Date.now();
  const hhmm = (t: number) => {
    const d = new Date(t);
    return `${String(d.getHours()).padStart(2, '0')}:${String(d.getMinutes()).padStart(2, '0')}`;
  };
  return (
    <div className="upbars" style={{ height }} role="img" aria-label="Availability over the last 24 hours">
      {bars.map((v, i) => {
        const to = end - (bars.length - 1 - i) * slotMs;
        return (
          <i
            key={i}
            className={`upbars__bar upbars__bar--${cls(v)}`}
            {...tipProps(`${hhmm(to - slotMs)} – ${hhmm(to)}`, () => [{ value: v === null ? '–' : formatRatio(v, 1), name: word(v) }])}
          />
        );
      })}
    </div>
  );
}
