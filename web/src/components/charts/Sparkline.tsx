// A tiny trend line with no axes. Stretches to its container.
import { useId } from 'react';

export interface SparklineProps {
  values: (number | null)[];
  /** CSS colour; defaults to the first series colour. */
  color?: string;
  /** Fill under the line. */
  area?: boolean;
  height?: number | string;
  /** Mark the last point with a dot. */
  endDot?: boolean;
  className?: string;
}

const W = 100;
const H = 32;

export function Sparkline({ values, color = 'var(--series-1)', area = true, height = '100%', endDot = false, className }: SparklineProps) {
  const id = useId();
  const nums = values.filter((v): v is number => v !== null && Number.isFinite(v));
  if (nums.length < 2) return <div className={`spark${className ? ` ${className}` : ''}`} style={{ height }} aria-hidden="true" />;
  const max = Math.max(...nums);
  const min = Math.min(0, ...nums);
  const span = max - min || 1;
  const x = (i: number) => (i / (values.length - 1)) * W;
  const y = (v: number) => H - 2 - ((v - min) / span) * (H - 4);

  // Break the path at nulls instead of bridging gaps.
  const segments: string[] = [];
  const areas: string[] = [];
  let run: [number, number][] = [];
  const flush = () => {
    if (run.length > 1) {
      const d = run.map(([px, py], i) => `${i ? 'L' : 'M'}${px.toFixed(2)} ${py.toFixed(2)}`).join('');
      segments.push(d);
      areas.push(`${d}L${run[run.length - 1][0].toFixed(2)} ${H}L${run[0][0].toFixed(2)} ${H}Z`);
    }
    run = [];
  };
  values.forEach((v, i) => {
    if (v === null || !Number.isFinite(v)) flush();
    else run.push([x(i), y(v)]);
  });
  flush();

  let lastIdx = values.length - 1;
  while (lastIdx > 0 && values[lastIdx] === null) lastIdx--;
  const last = values[lastIdx];

  return (
    <svg
      className={`spark${className ? ` ${className}` : ''}`}
      viewBox={`0 0 ${W} ${H}`}
      preserveAspectRatio="none"
      style={{ height, color }}
      role="img"
      aria-label="Trend"
    >
      {area && (
        <>
          <defs>
            <linearGradient id={id} x1="0" x2="0" y1="0" y2="1">
              <stop offset="0" stopColor="currentColor" stopOpacity="0.22" />
              <stop offset="1" stopColor="currentColor" stopOpacity="0" />
            </linearGradient>
          </defs>
          {areas.map((d, i) => <path key={i} d={d} fill={`url(#${id})`} />)}
        </>
      )}
      {segments.map((d, i) => (
        <path key={i} d={d} fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinejoin="round" strokeLinecap="round" vectorEffect="non-scaling-stroke" />
      ))}
      {endDot && last !== null && (
        <circle cx={x(lastIdx)} cy={y(last)} r="1.6" fill="currentColor" vectorEffect="non-scaling-stroke" />
      )}
    </svg>
  );
}
