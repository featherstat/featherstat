// Ranked horizontal bars: label, thin bar, value, optional change vs the previous period.
import type { Unit } from '../../api/types';
import { delta, formatValue } from '../../lib/format';
import { tipProps } from '../../lib/tip';
import { Empty } from '../States';

export interface BarListItem {
  label: string;
  value: number | null;
  /** Previous-period value; shows a delta when present. */
  prev?: number | null;
  /** CSS colour for this bar; defaults to one colour for every bar. */
  color?: string;
}

export interface BarListProps {
  items: BarListItem[];
  unit?: Unit;
  decimals?: number | null;
  /** Scale bars against this instead of the largest value. */
  max?: number;
  /** Show each row's share of the total next to its value. */
  share?: boolean;
  onSelect?: (item: BarListItem, index: number) => void;
  /** Tighter rows for small widgets. */
  dense?: boolean;
}

export function BarList({ items, unit = '', decimals, max, share = false, onSelect, dense = false }: BarListProps) {
  if (!items.length) return <Empty title="No data in this window" />;
  const top = max ?? Math.max(0, ...items.map((i) => i.value ?? 0));
  const total = items.reduce((s, i) => s + (i.value ?? 0), 0);
  return (
    <ol className={`barlist${dense ? ' barlist--dense' : ''}`}>
      {items.map((it, i) => {
        const pct = top > 0 && it.value !== null ? Math.max(0, Math.min(100, (it.value / top) * 100)) : 0;
        const d = it.prev !== undefined ? delta(it.value, it.prev) : null;
        const text = formatValue(it.value, unit, decimals);
        return (
          <li key={`${it.label}|${i}`}>
            <div
              className={`barlist__row${onSelect ? ' is-click' : ''}`}
              tabIndex={0}
              role={onSelect ? 'button' : undefined}
              onClick={onSelect ? () => onSelect(it, i) : undefined}
              onKeyDown={onSelect ? (e) => e.key === 'Enter' && onSelect(it, i) : undefined}
              {...tipProps(it.label, () => [
                { color: it.color ?? 'var(--series-1)', value: text, name: share && total > 0 && it.value !== null ? `${((it.value / total) * 100).toFixed(1)}% of total` : undefined },
                ...(it.prev !== undefined ? [{ value: formatValue(it.prev, unit, decimals), name: 'previous period' }] : []),
              ])}
            >
              <span className="barlist__label" title={it.label}>{it.label}</span>
              <span className="barlist__nums">
                {d && d.dir !== 'flat' && <span className={`delta delta--${d.dir}`}>{d.text}</span>}
                {share && total > 0 && it.value !== null && <span className="barlist__share">{((it.value / total) * 100).toFixed(0)}%</span>}
                <span className="barlist__value">{text}</span>
              </span>
              <span className="barlist__track" aria-hidden="true">
                <span className="barlist__bar" style={{ width: `${pct}%`, background: it.color }} />
              </span>
            </div>
          </li>
        );
      })}
    </ol>
  );
}
