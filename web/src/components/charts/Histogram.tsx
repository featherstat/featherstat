// Columns over ordered buckets (latency histogram). Thin columns, one colour, optional threshold marker.
import { tipProps } from '../../lib/tip';
import { Empty } from '../States';

export interface HistogramBucket {
  /** Axis label under the column ("≤ 5"). */
  label: string;
  count: number;
  /** Full description for the tooltip. */
  title?: string;
  /** Draw in the warning colour (past a threshold). */
  warn?: boolean;
}

export interface HistogramProps {
  buckets: HistogramBucket[];
  /** Index of the first bucket past the threshold: a marker line is drawn before it. */
  thresholdIndex?: number;
  thresholdLabel?: string;
  /** Unit word for the tooltip. */
  noun?: string;
}

export function Histogram({ buckets, thresholdIndex, thresholdLabel, noun = 'queries' }: HistogramProps) {
  const max = Math.max(0, ...buckets.map((b) => b.count));
  const total = buckets.reduce((s, b) => s + b.count, 0);
  if (!buckets.length || max === 0) return <Empty title="No queries measured yet" />;
  return (
    <div className="histo">
      <div className="histo__plot">
        {buckets.map((b, i) => (
          <div
            key={b.label + i}
            className={`histo__col${i === thresholdIndex ? ' histo__col--threshold' : ''}`}
            tabIndex={0}
            {...tipProps(b.title ?? b.label, () => [
              { color: b.warn ? 'var(--warn)' : 'var(--series-1)', value: b.count.toLocaleString('en-US'), name: noun },
              { value: total > 0 ? `${((b.count / total) * 100).toFixed(1)}%` : '–', name: 'of all' },
            ])}
          >
            {i === thresholdIndex && thresholdLabel && <span className="histo__mark">{thresholdLabel}</span>}
            <span
              className={`histo__bar${b.warn ? ' histo__bar--warn' : ''}`}
              style={{ height: `${b.count > 0 ? Math.max(1.5, (b.count / max) * 100) : 0}%` }}
            />
          </div>
        ))}
      </div>
      <div className="histo__axis" aria-hidden="true">
        {buckets.map((b, i) => <span key={b.label + i}>{b.label}</span>)}
      </div>
    </div>
  );
}
