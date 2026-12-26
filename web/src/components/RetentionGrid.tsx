// Retention visuals: the triangular cohort heat grid and the average retention curve.
// Colour does one job here — magnitude — so the grid uses the single-hue sequential
// ramp from lib/palette (read in reverse on the dark surface so "near zero" recedes).
import { useMemo, useState } from 'react';
import type { RetentionCohort } from '../api/types';
import { formatRatio, formatShort } from '../lib/format';
import { useElementSize } from '../lib/hooks';
import { sequentialSteps } from '../lib/palette';
import { tipHide, tipProps, tipShow } from '../lib/tip';
import { useUi } from '../store/ui';

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];
const DAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];
const RAMP_STEPS = 7;

export type RetentionUnit = 'day' | 'week';

export function cohortLabel(start: number, unit: RetentionUnit): string {
  const d = new Date(start);
  const md = `${MONTHS[d.getMonth()]} ${d.getDate()}`;
  return unit === 'week' ? `Week of ${md}` : `${DAYS[d.getDay()]} ${md}`;
}

export const periodLabel = (i: number, unit: RetentionUnit): string => `${unit === 'week' ? 'Week' : 'Day'} ${i}`;

export interface RetentionAverage {
  /** Weighted share retained in period i, over the cohorts that have reached it; null when none has. */
  ratio: number | null;
  /** Actors seen again in period i, summed over those cohorts. */
  retained: number;
  /** Combined size of those cohorts. */
  base: number;
  cohorts: number;
}

/** Average retention per period, weighted by cohort size, only over cohorts that reached the period. */
export function averageRetention(cohorts: RetentionCohort[], periods: number): RetentionAverage[] {
  const out: RetentionAverage[] = [];
  for (let i = 0; i < periods; i++) {
    let retained = 0;
    let base = 0;
    let n = 0;
    for (const c of cohorts) {
      const v = c.values[i];
      if (v === null || v === undefined || !(c.size > 0)) continue;
      retained += v;
      base += c.size;
      n++;
    }
    out.push({ ratio: base > 0 ? retained / base : null, retained, base, cohorts: n });
  }
  return out;
}

/** Relative luminance of a #rrggbb colour (WCAG). */
function luminance(hex: string): number {
  const n = parseInt(hex.slice(1), 16);
  const ch = (v: number) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * ch((n >> 16) & 255) + 0.7152 * ch((n >> 8) & 255) + 0.0722 * ch(n & 255);
}

/** Ink that reads on a ramp step: whichever of near-black / white has the higher contrast. */
const inkOn = (hex: string): string => {
  const l = luminance(hex);
  return (l + 0.05) / 0.05 >= 1.05 / (l + 0.05) ? '#0b0b0b' : '#ffffff';
};

/** A round upper bound for the colour scale: 0.37 → 0.4, 0.062 → 0.08, 0.004 → 0.005. */
function niceMax(v: number): number {
  if (!(v > 0)) return 1;
  for (const step of [0.005, 0.01, 0.02, 0.05, 0.08, 0.1, 0.15, 0.2, 0.25, 0.3, 0.4, 0.5, 0.6, 0.75, 1]) if (v <= step) return step;
  return 1;
}

export interface RetentionGridProps {
  cohorts: RetentionCohort[];
  unit: RetentionUnit;
  periods: number;
  mode: 'percent' | 'count';
  /** Plural noun for the actor ("users", "visitors"). */
  noun: string;
}

export function RetentionGrid({ cohorts, unit, periods, mode, noun }: RetentionGridProps) {
  const theme = useUi((s) => s.theme);
  const ramp = useMemo(() => sequentialSteps(theme, RAMP_STEPS), [theme]);
  const avg = useMemo(() => averageRetention(cohorts, periods), [cohorts, periods]);
  const cols = Array.from({ length: periods }, (_, i) => i);
  const totalSize = cohorts.reduce((s, c) => s + c.size, 0);

  // Period 0 is 100% by definition, so the colour scale spans the later periods only —
  // otherwise one saturated column would flatten every cell that carries information.
  const scaleMax = useMemo(() => {
    let m = 0;
    for (const c of cohorts) for (let i = 1; i < periods; i++) {
      const v = c.values[i];
      if (v !== null && v !== undefined && c.size > 0) m = Math.max(m, v / c.size);
    }
    return niceMax(m);
  }, [cohorts, periods]);

  const paint = (ratio: number | null, period: number): React.CSSProperties | undefined => {
    if (ratio === null || period === 0 || ratio <= 0) return undefined;
    const idx = Math.min(RAMP_STEPS - 1, Math.floor((ratio / scaleMax) * RAMP_STEPS));
    return { background: ramp[idx], color: inkOn(ramp[idx]) };
  };
  const text = (count: number, ratio: number | null): string =>
    mode === 'count' ? formatShort(count) : ratio === null ? '–' : ratio > 0 && ratio < 0.001 ? '<0.1%' : formatRatio(ratio, ratio >= 0.1 || ratio === 0 ? 0 : 1);

  return (
    <div className="rt-grid">
      <div className="rt-grid__scroll">
        <table>
          <thead>
            <tr>
              <th className="rt-grid__cohort" scope="col">Cohort</th>
              <th className="rt-grid__size" scope="col">Size</th>
              {cols.map((i) => <th key={i} scope="col">{periodLabel(i, unit)}</th>)}
            </tr>
          </thead>
          <tbody>
            <tr className="rt-grid__avg">
              <th className="rt-grid__cohort" scope="row">All cohorts</th>
              <td className="rt-grid__size">{totalSize.toLocaleString('en-US')}</td>
              {avg.map((a, i) => (
                <td key={i} className="rt-grid__td">
                  {a.ratio === null ? (
                    <span className="rt-cell rt-cell--blank" aria-hidden="true" />
                  ) : (
                    <span
                      className={`rt-cell${i === 0 ? ' rt-cell--base' : a.ratio <= 0 ? ' rt-cell--zero' : ''}`}
                      style={paint(a.ratio, i)}
                      tabIndex={0}
                      {...tipProps(`All cohorts · ${periodLabel(i, unit)}`, () => [
                        { value: formatRatio(a.ratio, 2), name: 'retained (weighted by cohort size)' },
                        { value: a.retained.toLocaleString('en-US'), name: `of ${a.base.toLocaleString('en-US')} ${noun}` },
                        { value: String(a.cohorts), name: a.cohorts === 1 ? 'cohort has reached this period' : 'cohorts have reached this period' },
                      ])}
                    >
                      {text(a.retained, a.ratio)}
                    </span>
                  )}
                </td>
              ))}
            </tr>
            {cohorts.map((c) => (
              <tr key={c.start}>
                <th className="rt-grid__cohort" scope="row">{cohortLabel(c.start, unit)}</th>
                <td className="rt-grid__size">{c.size.toLocaleString('en-US')}</td>
                {cols.map((i) => {
                  const v = c.values[i];
                  if (v === null || v === undefined) return <td key={i} className="rt-grid__td"><span className="rt-cell rt-cell--blank" aria-hidden="true" /></td>;
                  const ratio = c.size > 0 ? v / c.size : null;
                  return (
                    <td key={i} className="rt-grid__td">
                      <span
                        className={`rt-cell${i === 0 ? ' rt-cell--base' : v <= 0 ? ' rt-cell--zero' : ''}`}
                        style={paint(ratio, i)}
                        tabIndex={0}
                        {...tipProps(`${cohortLabel(c.start, unit)} · ${periodLabel(i, unit)}`, () => [
                          { value: formatRatio(ratio, 2), name: i === 0 ? 'the cohort itself' : 'came back' },
                          { value: v.toLocaleString('en-US'), name: `of ${c.size.toLocaleString('en-US')} ${noun}` },
                        ])}
                      >
                        {text(v, ratio)}
                      </span>
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      <div className="rt-legend" aria-hidden="true">
        <span>0%</span>
        <span className="rt-legend__ramp">{ramp.map((c) => <i key={c} style={{ background: c }} />)}</span>
        <span>{formatRatio(scaleMax, scaleMax < 0.01 ? 1 : 0)}</span>
        <span className="rt-legend__note">share of the cohort seen again · {periodLabel(0, unit)} is the cohort itself · blank = not reached yet</span>
      </div>
    </div>
  );
}

// ------------------------------------------------------------------ curve

const PAD = { top: 14, right: 18, bottom: 24, left: 40 };

/** The average retention curve: one line, share retained by period, 0–100%. */
export function RetentionCurve({ average, unit, noun, height = 190 }: { average: RetentionAverage[]; unit: RetentionUnit; noun: string; height?: number }) {
  const [ref, size] = useElementSize<HTMLDivElement>();
  const [hover, setHover] = useState<number | null>(null);
  const w = Math.max(0, size.width);
  const iw = Math.max(1, w - PAD.left - PAD.right);
  const ih = height - PAD.top - PAD.bottom;
  const n = average.length;
  const x = (i: number) => PAD.left + (n > 1 ? (i / (n - 1)) * iw : iw / 2);
  const y = (r: number) => PAD.top + (1 - r) * ih;
  const pts = average.map((a, i) => ({ ...a, i })).filter((a): a is RetentionAverage & { i: number; ratio: number } => a.ratio !== null);
  const path = pts.map((p, k) => `${k ? 'L' : 'M'}${x(p.i).toFixed(1)},${y(p.ratio).toFixed(1)}`).join(' ');
  const lastPt = pts[pts.length - 1];
  // Label every other tick when the periods get crowded.
  const every = Math.max(1, Math.ceil(n / Math.max(1, Math.floor(iw / 56))));

  const onMove = (e: React.PointerEvent<SVGSVGElement>) => {
    if (!pts.length) return;
    const rect = e.currentTarget.getBoundingClientRect();
    const px = e.clientX - rect.left;
    let best = pts[0];
    for (const p of pts) if (Math.abs(x(p.i) - px) < Math.abs(x(best.i) - px)) best = p;
    setHover(best.i);
    tipShow(e.clientX, e.clientY, periodLabel(best.i, unit), [
      { color: 'var(--series-1)', value: formatRatio(best.ratio, 2), name: 'retained on average' },
      { value: best.retained.toLocaleString('en-US'), name: `of ${best.base.toLocaleString('en-US')} ${noun}` },
      { value: String(best.cohorts), name: best.cohorts === 1 ? 'cohort reached this period' : 'cohorts reached this period' },
    ]);
  };
  const hp = hover === null ? null : pts.find((p) => p.i === hover) ?? null;

  return (
    <div className="rt-curve" ref={ref} style={{ height }}>
      {w > 40 && (
        <svg
          width={w}
          height={height}
          role="img"
          aria-label={`Average retention by ${unit}: ${pts.map((p) => `${periodLabel(p.i, unit)} ${formatRatio(p.ratio)}`).join(', ')}`}
          onPointerMove={onMove}
          onPointerLeave={() => {
            setHover(null);
            tipHide();
          }}
        >
          {[0, 0.25, 0.5, 0.75, 1].map((t) => (
            <g key={t}>
              <line className={t === 0 ? 'rt-curve__axis' : 'rt-curve__grid'} x1={PAD.left} x2={w - PAD.right} y1={y(t)} y2={y(t)} />
              <text className="rt-curve__tick" x={PAD.left - 8} y={y(t)} dy="0.32em" textAnchor="end">{t * 100}%</text>
            </g>
          ))}
          {average.map((_, i) => (i % every === 0 || i === n - 1) && (
            <text key={i} className="rt-curve__tick" x={x(i)} y={height - 7} textAnchor="middle">{i === 0 ? periodLabel(0, unit) : i}</text>
          ))}
          {hp && <line className="rt-curve__cross" x1={x(hp.i)} x2={x(hp.i)} y1={PAD.top} y2={PAD.top + ih} />}
          {pts.length > 1 && <path className="rt-curve__line" d={path} />}
          {pts.map((p) => (
            <circle key={p.i} className={`rt-curve__dot${hp?.i === p.i ? ' is-hover' : ''}`} cx={x(p.i)} cy={y(p.ratio)} r={hp?.i === p.i ? 5 : 4} />
          ))}
          {lastPt && lastPt.i > 0 && (
            <text className="rt-curve__label" x={x(lastPt.i)} y={y(lastPt.ratio) - 10} textAnchor={lastPt.i === n - 1 ? 'end' : 'middle'}>
              {formatRatio(lastPt.ratio, lastPt.ratio < 0.1 ? 1 : 0)}
            </text>
          )}
        </svg>
      )}
    </div>
  );
}
