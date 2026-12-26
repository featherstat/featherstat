// Part-to-whole at a glance. At most six named parts; the tail folds into "Other".
import type { Unit } from '../../api/types';
import { formatValue } from '../../lib/format';
import { useElementSize } from '../../lib/hooks';
import { seriesVar } from '../../lib/palette';
import { tipHide, tipShow } from '../../lib/tip';
import { Empty } from '../States';

export interface DonutSlice {
  label: string;
  value: number;
}

export interface DonutProps {
  slices: DonutSlice[];
  unit?: Unit;
  decimals?: number | null;
  /** Caption under the total in the middle. */
  centerLabel?: string;
  /** Parts beyond this are folded into "Other". */
  maxSlices?: number;
}

const TAU = Math.PI * 2;

function arc(cx: number, cy: number, r0: number, r1: number, a0: number, a1: number): string {
  const p = (r: number, a: number) => `${(cx + r * Math.sin(a)).toFixed(2)} ${(cy - r * Math.cos(a)).toFixed(2)}`;
  const large = a1 - a0 > Math.PI ? 1 : 0;
  return `M${p(r1, a0)}A${r1} ${r1} 0 ${large} 1 ${p(r1, a1)}L${p(r0, a1)}A${r0} ${r0} 0 ${large} 0 ${p(r0, a0)}Z`;
}

export function Donut({ slices, unit = '', decimals, centerLabel = 'total', maxSlices = 6 }: DonutProps) {
  const [ref, size] = useElementSize<HTMLDivElement>();
  const clean = slices.filter((s) => s.value > 0);
  const total = clean.reduce((s, x) => s + x.value, 0);
  if (!clean.length || total <= 0) return <Empty title="No data in this window" />;

  const sorted = [...clean].sort((a, b) => b.value - a.value);
  const head = sorted.slice(0, maxSlices);
  const tail = sorted.slice(maxSlices);
  const parts = head.map((s, i) => ({ ...s, color: seriesVar(i) }));
  if (tail.length) parts.push({ label: `Other (${tail.length})`, value: tail.reduce((s, x) => s + x.value, 0), color: 'var(--series-overflow)' });

  const side = size.width > size.height * 1.35;
  // Stacked: the legend gets a row per part unless that would shrink the ring below ~110px (then it scrolls).
  const ROW = 19;
  const roomFor = (rows: number) => size.height - rows * ROW - 10;
  const stackedBox = roomFor(parts.length) >= 110 ? roomFor(parts.length) : Math.max(roomFor(Math.min(parts.length, 3)), Math.min(110, roomFor(2)));
  const box = Math.max(60, Math.min(side ? size.height : stackedBox, side ? size.width * 0.5 : size.width, 260));
  const R = 50;
  const r = 33;
  // A 2px gap in the surface colour separates the parts.
  const gap = parts.length > 1 ? (2 / box) * 100 / R : 0;
  let a = 0;

  return (
    <div className={`donut${side ? ' donut--side' : ''}`} ref={ref}>
      <svg className="donut__svg" viewBox="0 0 100 100" width={box} height={box} role="img" aria-label="Share of total">
        {parts.map((p) => {
          const frac = p.value / total;
          const a0 = a;
          const a1 = a + frac * TAU;
          a = a1;
          const pad = Math.min(gap / 2, (a1 - a0) / 4);
          const d = frac >= 0.9999 ? `${arc(50, 50, r, R, 0, Math.PI)}${arc(50, 50, r, R, Math.PI, TAU - 0.0001)}` : arc(50, 50, r, R, a0 + pad, a1 - pad);
          const show = (e: React.PointerEvent | React.FocusEvent) => {
            const rect = (e.currentTarget as Element).getBoundingClientRect();
            const x = 'clientX' in e ? e.clientX : rect.left + rect.width / 2;
            const y = 'clientY' in e ? e.clientY : rect.top + rect.height / 2;
            tipShow(x, y, p.label, [{ color: p.color, value: formatValue(p.value, unit, decimals), name: `${(frac * 100).toFixed(1)}%` }]);
          };
          return <path key={p.label} className="donut__arc" d={d} fill={p.color} tabIndex={0} onPointerMove={show} onPointerLeave={tipHide} onFocus={show} onBlur={tipHide} />;
        })}
        <text className="donut__total" x="50" y="50" textAnchor="middle" dominantBaseline="central">{formatValue(total, unit === '' ? 'short' : unit, decimals)}</text>
        <text className="donut__caption" x="50" y="61" textAnchor="middle">{centerLabel}</text>
      </svg>
      <ul className="donut__legend">
        {parts.map((p) => (
          <li key={p.label}>
            <i className="legend__key legend__key--box" style={{ background: p.color }} />
            <span className="legend__name" title={p.label}>{p.label}</span>
            <span className="legend__val">{((p.value / total) * 100).toFixed(1)}%</span>
            <span className="legend__val legend__val--strong">{formatValue(p.value, unit, decimals)}</span>
          </li>
        ))}
      </ul>
    </div>
  );
}
