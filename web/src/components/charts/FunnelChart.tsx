// Ordered step conversion: one row per step, bar = share of entrants.
import type { FunnelStepResult } from '../../api/types';
import { formatDuration, formatRatio, formatShort } from '../../lib/format';
import { tipProps } from '../../lib/tip';
import { Empty } from '../States';

export interface FunnelChartProps {
  steps: FunnelStepResult[];
  dense?: boolean;
}

export function FunnelChart({ steps, dense = false }: FunnelChartProps) {
  if (!steps.length) return <Empty title="No steps" hint="Add at least two steps to see conversion." />;
  const first = steps[0].count;
  return (
    <ol className={`funnel${dense ? ' funnel--dense' : ''}`}>
      {steps.map((s, i) => {
        const pct = first > 0 ? (s.count / first) * 100 : 0;
        const dropped = i > 0 ? steps[i - 1].count - s.count : 0;
        return (
          <li
            key={`${s.label}|${i}`}
            className="funnel__step"
            tabIndex={0}
            {...tipProps(`${i + 1}. ${s.label}`, () => [
              { color: 'var(--series-1)', value: s.count.toLocaleString('en-US'), name: 'reached this step' },
              { value: formatRatio(s.conv_first), name: 'of entrants' },
              ...(i > 0 ? [{ value: formatRatio(s.conv_prev), name: 'of previous step' }, { value: dropped.toLocaleString('en-US'), name: 'dropped off' }] : []),
              ...(s.median_ms !== null ? [{ value: formatDuration(s.median_ms), name: 'median time from previous' }] : []),
            ])}
          >
            <div className="funnel__head">
              <span className="funnel__idx">{i + 1}</span>
              <span className="funnel__label" title={s.label}>{s.label}</span>
              {s.median_ms !== null && <span className="funnel__time" title="Median time from the previous step">{formatDuration(s.median_ms)}</span>}
              <span className="funnel__count">{formatShort(s.count)}</span>
              <span className="funnel__pct">{formatRatio(s.conv_first)}</span>
            </div>
            <div className="funnel__track" aria-hidden="true">
              <span className="funnel__bar" style={{ width: `${Math.max(pct, s.count > 0 ? 0.5 : 0)}%` }} />
            </div>
            {i > 0 && (
              <span className="funnel__drop">
                {formatRatio(s.conv_prev)} continued{dropped > 0 ? ` · ${formatShort(dropped)} dropped` : ''}
              </span>
            )}
          </li>
        );
      })}
    </ol>
  );
}
