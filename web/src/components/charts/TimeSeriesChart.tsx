// Time series on canvas (uPlot): line / area / bars, stacking, a dashed "previous
// period" ghost, a crosshair synced across every chart on the page, a tooltip that
// lists every series at the hovered bucket, and drag-to-zoom.
import { useEffect, useMemo, useRef, useState } from 'react';
import uPlot from 'uplot';
import 'uplot/dist/uPlot.min.css';
import type { SeriesStyle, Unit } from '../../api/types';
import { formatAxis, formatBucket, formatValue } from '../../lib/format';
import { useElementSize } from '../../lib/hooks';
import { mix, seriesHex, seriesVar, withAlpha } from '../../lib/palette';
import { useUi } from '../../store/ui';
import { Empty } from '../States';

/** Every chart with this sync key shares one crosshair. */
export const CHART_SYNC_KEY = 'featherstat';

export interface ChartSeries {
  /** Stable identity (drives colour and legend toggles). */
  id: string;
  name: string;
  values: (number | null)[];
  /** Aggregate over the whole window, shown in the legend. */
  total?: number | null;
  /** Palette slot 0–7; anything else draws in the neutral overflow ink. Defaults to the index. */
  slot?: number;
}

/** Annotations drawn with the data: horizontal lines (thresholds) and shaded time spans. */
export interface ChartMarks {
  lines?: { value: number; tone: 'crit' | 'warn'; label?: string }[];
  /**
   * A span is shaded over the full height of the plot. With `series` (an index into the
   * chart's series) it is instead drawn as a thin bar in that series' colour, in a lane of
   * its own along the top edge, so several series can each show when they were affected.
   */
  regions?: { from: number; to: number; tone: 'crit' | 'warn' | 'pending'; series?: number }[];
}

export interface TimeSeriesChartProps {
  /** Bucket starts, epoch ms. */
  times: number[];
  series: ChartSeries[];
  /** Previous-period values, one array per series in the same order, aligned by index. Drawn dashed. */
  compare?: (number | null)[][];
  /** Bucket size in ms (labels and bar widths). */
  intervalMs?: number;
  style?: SeriesStyle;
  stacked?: boolean;
  unit?: Unit;
  decimals?: number | null;
  /** `auto` shows the legend for two or more series. */
  legend?: 'auto' | 'always' | 'none';
  /** Crosshair group; null opts out. */
  syncKey?: string | null;
  /** Called with the dragged window (epoch ms). */
  onZoom?: (from: number, to: number) => void;
  /** Called on double-click. */
  onZoomOut?: () => void;
  /** Hide axes for a tiny chart. */
  bare?: boolean;
  /** Pin the lower / upper end of the y axis (e.g. 0 and 100 for a percentage). Unset = fit the data. */
  yMin?: number | null;
  yMax?: number | null;
  /** Threshold lines and shaded spans (the alert preview). The y axis always makes room for the lines. */
  marks?: ChartMarks;
}

interface Meta {
  names: string[];
  colors: string[];
  raw: (number | null)[][];
  prev: ((number | null)[] | undefined)[];
  /** uPlot series index (1-based) → index into `series`, or -1 for a ghost. */
  map: number[];
  times: number[];
  intervalMs: number;
  unit: Unit;
  decimals: number | null | undefined;
  hidden: Set<string>;
  ids: string[];
}

function cssVar(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

const NICE = [1, 2, 5, 10, 20, 50, 100, 200, 500];
/** Tick steps that land on round numbers of the display unit (uPlot's default is powers of ten). */
// Binary steps stay round on both sides of a unit boundary: 256 kB, 512 kB, 768 kB, 1 MB, 1.25 MB…
const BYTE_INCRS = [0, 1, 2, 3, 4, 5].flatMap((p) => [1, 2, 4, 8, 16, 32, 64, 128, 256, 512].map((n) => n * 1024 ** p));
const MS_INCRS = [
  0.001, 0.002, 0.005, 0.01, 0.02, 0.05, 0.1, 0.2, 0.5, ...NICE,
  1000, 2000, 5000, 10_000, 15_000, 30_000, 60_000, 120_000, 300_000, 600_000, 900_000, 1_800_000,
  3_600_000, 7_200_000, 14_400_000, 21_600_000, 43_200_000, 86_400_000, 172_800_000, 604_800_000,
];

const pad2 = (n: number) => String(n).padStart(2, '0');
const MON = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

function xTickLabels(splits: number[], incr: number): string[] {
  let lastDay = '';
  return splits.map((t, i) => {
    const d = new Date(t);
    const day = `${MON[d.getMonth()]} ${d.getDate()}`;
    if (incr >= 86_400_000) return day;
    const time = `${pad2(d.getHours())}:${pad2(d.getMinutes())}${incr < 60_000 ? `:${pad2(d.getSeconds())}` : ''}`;
    const newDay = day !== lastDay;
    lastDay = day;
    // Name the date where it changes, so a multi-day window stays readable on one row.
    return newDay && i > 0 && d.getHours() === 0 && d.getMinutes() === 0 ? day : time;
  });
}

export function TimeSeriesChart({
  times, series, compare, intervalMs, style = 'line', stacked = false, unit = '', decimals,
  legend = 'auto', syncKey = CHART_SYNC_KEY, onZoom, onZoomOut, bare = false, yMin = null, yMax = null, marks,
}: TimeSeriesChartProps) {
  const marksRef = useRef(marks);
  marksRef.current = marks;
  const theme = useUi((s) => s.theme);
  const [plotRef, size, plotEl] = useElementSize<HTMLDivElement>();
  const plot = useRef<uPlot | null>(null);
  const tip = useRef<HTMLDivElement | null>(null);
  const hovering = useRef(false);
  const meta = useRef<Meta | null>(null);
  const [hidden, setHidden] = useState<Set<string>>(() => new Set());
  const cb = useRef({ onZoom, onZoomOut });
  cb.current = { onZoom, onZoomOut };
  const fixedY = useRef({ yMin, yMax });
  fixedY.current = { yMin, yMax };

  // Several bar series cannot share an x position without hiding each other, so they stack.
  const stack = stacked || (style === 'bars' && series.length > 1);
  const interval = intervalMs ?? (times.length > 1 ? times[1] - times[0] : 60_000);
  const ghosts = !!compare && compare.length > 0;

  // The structure of the chart. Data changes go through setData; this rebuilds the plot.
  const signature = [
    theme, style, stack, unit, bare, syncKey ?? '', ghosts,
    series.map((s) => `${s.id}:${s.slot ?? ''}`).join(','),
    style === 'bars' ? interval : 0,
    times.length < 3,
    yMin ?? '', yMax ?? '',
  ].join('|');

  const built = useMemo(() => {
    const n = times.length;
    const surface = theme === 'dark' ? '#141a23' : '#ffffff';
    const colors = series.map((s, i) => seriesHex(s.slot ?? i, theme));
    const data: (number | null)[][] = [];
    const opts: uPlot.Series[] = [];
    const map: number[] = [];
    const lineWidth = series.length > 4 ? 1.5 : 2;

    const fit = (v: (number | null)[]): (number | null)[] =>
      v.length === n ? v : Array.from({ length: n }, (_, i) => (i < v.length ? v[i] : null));

    const visible = series.map((s) => !hidden.has(s.id));

    // Ghosts first, so the current period paints over them.
    if (ghosts && compare) {
      if (stack) {
        const total = Array.from({ length: n }, (_, j) => {
          let sum: number | null = null;
          compare.forEach((c, i) => {
            const v = c[j];
            if (visible[i] && v !== null && v !== undefined) sum = (sum ?? 0) + v;
          });
          return sum;
        });
        data.push(total);
        map.push(-1);
        opts.push({ label: 'Previous period', stroke: cssVar('--ink-3'), width: 1.25, dash: [4, 4], points: { show: false }, spanGaps: false });
      } else {
        series.forEach((s, i) => {
          data.push(fit(compare[i] ?? []));
          map.push(-1);
          opts.push({
            label: `${s.name} (previous)`,
            show: visible[i],
            stroke: withAlpha(colors[i], 0.55),
            width: 1.25,
            dash: [4, 4],
            points: { show: false },
            spanGaps: false,
          });
        });
      }
    }

    const cum = new Array<number>(n).fill(0);
    const stackedVals = series.map((s, i) => {
      if (!stack) return fit(s.values);
      const vals = fit(s.values);
      return vals.map((v, j) => {
        if (!visible[i]) return null;
        cum[j] += v ?? 0;
        return cum[j];
      });
    });

    // Stacks are painted from the tallest cumulative layer down, each layer opaque.
    const order = series.map((_, i) => i);
    if (stack) order.reverse();
    for (const i of order) {
      const c = colors[i];
      const s: uPlot.Series = {
        label: series[i].name,
        show: visible[i],
        stroke: c,
        width: style === 'bars' ? 0 : stack ? 1.25 : lineWidth,
        spanGaps: false,
        points: { show: n < 3 && style !== 'bars', size: 8, fill: c, stroke: surface, width: 2 },
      };
      if (style === 'bars') {
        s.fill = c;
        s.paths = uPlot.paths.bars!({ size: [0.72, 24], gap: 2, radius: stack ? 0 : 0.18 });
      } else if (stack) {
        s.fill = mix(c, surface, 0.5);
      } else if (style === 'area') {
        s.fill = withAlpha(c, 0.12);
      }
      data.push(stackedVals[i]);
      map.push(i);
      opts.push(s);
    }

    return { data: [times, ...data] as uPlot.AlignedData, opts, map, colors, surface };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [times, series, compare, theme, style, stack, hidden, ghosts]);

  meta.current = {
    names: series.map((s) => s.name),
    colors: built.colors,
    raw: series.map((s) => s.values),
    prev: series.map((_, i) => compare?.[i]),
    map: built.map,
    times,
    intervalMs: interval,
    unit,
    decimals,
    hidden,
    ids: series.map((s) => s.id),
  };

  const hideTip = () => {
    if (tip.current) tip.current.style.display = 'none';
  };

  const renderTip = (u: uPlot) => {
    const m = meta.current;
    const idx = u.cursor.idx;
    if (!m || !hovering.current || idx === null || idx === undefined || (u.cursor.left ?? -1) < 0) {
      hideTip();
      return;
    }
    let el = tip.current;
    if (!el) {
      el = document.createElement('div');
      el.className = 'chart-tip';
      document.body.appendChild(el);
      tip.current = el;
    }
    el.textContent = '';
    const head = document.createElement('div');
    head.className = 'chart-tip__head';
    head.textContent = formatBucket(m.times[idx], m.intervalMs);
    el.appendChild(head);

    const rows = m.raw
      .map((vals, i) => ({ i, v: vals[idx] ?? null, p: m.prev[i]?.[idx] }))
      .filter((r) => !m.hidden.has(m.ids[r.i]))
      .sort((a, b) => (b.v ?? -Infinity) - (a.v ?? -Infinity));
    const MAX = 12;
    for (const r of rows.slice(0, MAX)) {
      const row = document.createElement('div');
      row.className = 'chart-tip__row';
      const key = document.createElement('i');
      key.className = 'chart-tip__key';
      key.style.background = m.colors[r.i];
      const val = document.createElement('b');
      val.textContent = formatValue(r.v, m.unit, m.decimals);
      const name = document.createElement('span');
      name.className = 'chart-tip__name';
      name.textContent = m.names[r.i];
      row.append(key, val, name);
      if (r.p !== undefined) {
        const prev = document.createElement('span');
        prev.className = 'chart-tip__prev';
        prev.textContent = `prev ${formatValue(r.p, m.unit, m.decimals)}`;
        row.appendChild(prev);
      }
      el.appendChild(row);
    }
    if (rows.length > MAX) {
      const more = document.createElement('div');
      more.className = 'chart-tip__more';
      more.textContent = `+${rows.length - MAX} more`;
      el.appendChild(more);
    }
    el.style.display = 'block';
    const over = u.over.getBoundingClientRect();
    const w = el.offsetWidth;
    const h = el.offsetHeight;
    let left = over.left + (u.cursor.left ?? 0) + 14;
    if (left + w > window.innerWidth - 8) left = over.left + (u.cursor.left ?? 0) - w - 14;
    let top = over.top + 6;
    if (top + h > window.innerHeight - 8) top = Math.max(8, window.innerHeight - h - 8);
    el.style.left = `${Math.max(8, left)}px`;
    el.style.top = `${top}px`;
  };

  // Build (and rebuild on structural change).
  useEffect(() => {
    const host = plotEl;
    if (!host || !times.length || !series.length || size.width < 20 || size.height < 20) return;
    const ink = cssVar('--ink-3');
    const grid = cssVar('--chart-grid');
    const axis = cssVar('--chart-axis');
    const font = `11px ${cssVar('--font-mono') || 'monospace'}`;
    const m = () => meta.current!;

    const opts: uPlot.Options = {
      width: Math.floor(size.width),
      height: Math.floor(size.height),
      ms: 1,
      pxAlign: true,
      legend: { show: false },
      padding: bare ? [2, 0, 2, 0] : [8, 10, 0, 0],
      cursor: {
        x: true,
        y: false,
        points: {
          size: 8,
          width: 2,
          stroke: (_u: uPlot, sidx: number) => (m().map[sidx - 1] >= 0 ? built.surface : 'transparent'),
          fill: (_u: uPlot, sidx: number) => {
            const i = m().map[sidx - 1];
            return i >= 0 ? m().colors[i] : 'transparent';
          },
          ...(style === 'bars' ? { show: false } : {}),
        },
        drag: { x: true, y: false, setScale: false },
        ...(syncKey ? { sync: { key: syncKey, setSeries: false } } : {}),
      },
      select: { show: true, left: 0, top: 0, width: 0, height: 0 },
      scales: {
        x: {
          time: true,
          ...(style === 'bars'
            ? { range: (_u: uPlot, min: number, max: number): [number, number] => [min - interval / 2, max + interval / 2] }
            : {}),
        },
        y: {
          range: (_u: uPlot, dataMin: number | null, dataMax: number | null): [number, number] => {
            const { yMin: fmin, yMax: fmax } = fixedY.current;
            // threshold lines count as data: the axis must show them even when the values are far away
            let dmin = dataMin !== null && Number.isFinite(dataMin) ? dataMin : null;
            let dmax = dataMax !== null && Number.isFinite(dataMax) ? dataMax : null;
            for (const l of marksRef.current?.lines ?? []) {
              dmin = dmin === null ? l.value : Math.min(dmin, l.value);
              dmax = dmax === null ? l.value : Math.max(dmax, l.value);
            }
            const has = dmin !== null && dmax !== null && Number.isFinite(dmin) && Number.isFinite(dmax);
            if (!has && (fmin === null || fmax === null)) return [fmin ?? 0, fmax ?? (fmin ?? 0) + 1];
            const lo = Math.min(0, dmin ?? 0);
            const hi = (dmax ?? 0) <= lo ? lo + 1 : dmax!;
            const autoLo = lo < 0 ? lo - (hi - lo) * 0.06 : 0;
            const autoHi = hi + (hi - lo) * 0.08;
            const outLo = fmin ?? autoLo;
            const outHi = fmax ?? autoHi;
            return outHi > outLo ? [outLo, outHi] : [outLo, outLo + 1];
          },
        },
      },
      axes: [
        {
          show: !bare,
          stroke: ink,
          font,
          size: 24,
          gap: 4,
          space: 64,
          grid: { show: false },
          ticks: { show: true, stroke: axis, width: 1, size: 4 },
          border: { show: true, stroke: axis, width: 1 },
          values: (u: uPlot, splits: number[], _a: number, _space: number, incr: number) => {
            // A label is centred on its tick; one that would run past the canvas edge is cut off, so drop it.
            const room = u.over.clientWidth + 10;
            return xTickLabels(splits, incr).map((label, i) => (u.valToPos(splits[i], 'x') + label.length * 3.4 > room ? '' : label));
          },
        },
        {
          show: !bare,
          stroke: ink,
          font,
          gap: 6,
          space: 28,
          grid: { show: true, stroke: grid, width: 1 },
          ticks: { show: false },
          ...(unit === 'bytes' ? { incrs: BYTE_INCRS } : unit === 'ms' ? { incrs: MS_INCRS } : {}),
          values: (_u: uPlot, splits: number[]) => splits.map((v) => formatAxis(v, m().unit)),
          size: (self: uPlot, values: string[] | null, axisIdx: number, cycleNum: number) => {
            const ax = self.axes[axisIdx] as uPlot.Axis & { _size?: number };
            if (cycleNum > 1 && ax._size) return ax._size;
            const longest = (values ?? []).reduce((a, v) => (v.length > a.length ? v : a), '');
            self.ctx.font = `${11 * devicePixelRatio}px ${cssVar('--font-mono') || 'monospace'}`;
            return Math.ceil(self.ctx.measureText(longest).width / devicePixelRatio) + 12;
          },
        },
      ],
      series: [{}, ...built.opts],
      hooks: {
        drawClear: [
          (u) => {
            const regions = marksRef.current?.regions;
            if (!regions?.length) return;
            const { ctx, bbox } = u;
            ctx.save();
            ctx.beginPath();
            ctx.rect(bbox.left, bbox.top, bbox.width, bbox.height);
            ctx.clip();
            for (const r of regions) {
              const x0 = u.valToPos(r.from, 'x', true);
              const x1 = u.valToPos(r.to, 'x', true);
              const w = Math.max(x1 - x0, 2 * devicePixelRatio);
              if (r.series !== undefined) {
                const lane = 5 * devicePixelRatio;
                ctx.fillStyle = withAlpha(m().colors[r.series] ?? cssVar('--crit'), r.tone === 'crit' ? 1 : r.tone === 'warn' ? 0.55 : 0.25);
                ctx.fillRect(x0, bbox.top + r.series * lane, w, 3 * devicePixelRatio);
                continue;
              }
              const hex = cssVar(r.tone === 'crit' ? '--crit' : '--warn');
              ctx.fillStyle = withAlpha(hex, r.tone === 'pending' ? 0.1 : r.tone === 'warn' ? 0.2 : 0.18);
              ctx.fillRect(x0, bbox.top, w, bbox.height);
              if (r.tone !== 'pending') {
                ctx.fillStyle = hex;
                ctx.fillRect(x0, bbox.top, w, 2 * devicePixelRatio);
              }
            }
            ctx.restore();
          },
        ],
        draw: [
          (u) => {
            const lines = marksRef.current?.lines;
            if (!lines?.length) return;
            const { ctx, bbox } = u;
            const dpr = devicePixelRatio;
            ctx.save();
            ctx.font = `500 ${10 * dpr}px ${cssVar('--font-mono') || 'monospace'}`;
            ctx.textBaseline = 'bottom';
            ctx.textAlign = 'right';
            for (const l of lines) {
              const y = Math.round(u.valToPos(l.value, 'y', true));
              if (y < bbox.top - 1 || y > bbox.top + bbox.height + 1) continue;
              const ink = cssVar(l.tone === 'crit' ? '--crit-ink' : '--warn-ink');
              ctx.strokeStyle = cssVar(l.tone === 'crit' ? '--crit' : '--warn');
              ctx.lineWidth = 1.5 * dpr;
              ctx.setLineDash([5 * dpr, 4 * dpr]);
              ctx.beginPath();
              ctx.moveTo(bbox.left, y);
              ctx.lineTo(bbox.left + bbox.width, y);
              ctx.stroke();
              if (l.label) {
                ctx.setLineDash([]);
                ctx.fillStyle = ink;
                // above the line, or below it when the line hugs the top edge
                const above = y - bbox.top > 14 * dpr;
                ctx.textBaseline = above ? 'bottom' : 'top';
                ctx.fillText(l.label, bbox.left + bbox.width - 4 * dpr, above ? y - 3 * dpr : y + 3 * dpr);
              }
            }
            ctx.restore();
          },
        ],
        setCursor: [renderTip],
        setSelect: [
          (u) => {
            if (u.select.width <= 0) return;
            const fromV = u.posToVal(u.select.left, 'x');
            const toV = u.posToVal(u.select.left + u.select.width, 'x');
            const wide = u.select.width >= 4;
            u.setSelect({ left: 0, top: 0, width: 0, height: 0 }, false);
            // A synced drag is replayed on every chart; only the one under the pointer acts on it.
            if (hovering.current && wide && toV > fromV) cb.current.onZoom?.(fromV, toV);
          },
        ],
      },
    };

    const u = new uPlot(opts, built.data, host);
    plot.current = u;
    const enter = () => {
      hovering.current = true;
    };
    const leave = () => {
      hovering.current = false;
      hideTip();
    };
    const dbl = () => cb.current.onZoomOut?.();
    u.over.addEventListener('mouseenter', enter);
    u.over.addEventListener('mouseleave', leave);
    u.over.addEventListener('dblclick', dbl);
    if (!cb.current.onZoom) u.over.style.cursor = 'default';

    return () => {
      u.over.removeEventListener('mouseenter', enter);
      u.over.removeEventListener('mouseleave', leave);
      u.over.removeEventListener('dblclick', dbl);
      u.destroy();
      plot.current = null;
      hovering.current = false;
      hideTip();
    };
    // Rebuilt only when the structure changes; data and size are pushed below.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [signature, plotEl, times.length > 0 && series.length > 0, size.width >= 20 && size.height >= 20]);

  // Push new data into the existing plot.
  useEffect(() => {
    const u = plot.current;
    if (!u) return;
    u.batch(() => {
      built.opts.forEach((s, i) => {
        if (u.series[i + 1] && u.series[i + 1].show !== (s.show ?? true)) u.setSeries(i + 1, { show: s.show ?? true }, false);
      });
      u.setData(built.data);
    });
    if (hovering.current) renderTip(u);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [built]);

  useEffect(() => {
    const u = plot.current;
    if (u && size.width >= 20 && size.height >= 20) u.setSize({ width: Math.floor(size.width), height: Math.floor(size.height) });
  }, [size.width, size.height]);

  // New marks: re-fit the y axis (a threshold may now be outside it) and repaint.
  useEffect(() => {
    const u = plot.current;
    if (u) u.setData(u.data);
  }, [marks]);

  useEffect(
    () => () => {
      tip.current?.remove();
      tip.current = null;
    },
    [],
  );

  const showLegend = legend === 'always' || (legend === 'auto' && series.length > 1);
  const toggle = (id: string, solo: boolean) =>
    setHidden((h) => {
      if (solo) {
        const others = series.filter((s) => s.id !== id).map((s) => s.id);
        const alreadySolo = !h.has(id) && others.every((o) => h.has(o));
        return alreadySolo ? new Set() : new Set(others);
      }
      const next = new Set(h);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });

  const empty = !times.length || !series.length;

  return (
    <div className="tsc">
      <div className="tsc__plot" ref={plotRef} />
      {empty && <div className="tsc__empty"><Empty title="No data in this window" /></div>}
      {showLegend && !empty && (
        <ul className="legend" aria-label="Series">
          {series.map((s, i) => (
            <li key={s.id}>
              <button
                type="button"
                className={`legend__item${hidden.has(s.id) ? ' is-off' : ''}`}
                onClick={(e) => toggle(s.id, e.metaKey || e.ctrlKey || e.shiftKey)}
                title={`${s.name}: click to hide, shift-click to show only this`}
              >
                <i className={`legend__key legend__key--${style === 'line' && !stack ? 'line' : 'box'}`} style={{ background: seriesVar(s.slot ?? i) }} />
                <span className="legend__name">{s.name}</span>
                {s.total !== undefined && <span className="legend__val">{formatValue(s.total, unit, decimals)}</span>}
              </button>
            </li>
          ))}
          {ghosts && (
            <li className="legend__note"><i className="legend__key legend__key--dash" /> previous period</li>
          )}
        </ul>
      )}
    </div>
  );
}
