// A Sankey-style flow diagram in plain SVG: one column per step, node height ∝ count,
// curved ribbons with width ∝ count. Time always reads left → right, so a "before"
// flow is drawn mirrored with its anchor in the last column.
import { useMemo, useState } from 'react';
import type { FlowLink, FlowNode } from '../api/types';
import { formatRatio, formatShort } from '../lib/format';
import { useElementSize } from '../lib/hooks';
import { seriesVar, useStableSlots } from '../lib/palette';
import { tipHide, tipShow } from '../lib/tip';

export const isMutedLabel = (label: string): boolean => label === '(exit)' || label === '(entry)' || label === '(other)';

/** `/blog/a-very-long-slug-here` → `/blog/a-ver…lug-here` */
export function truncateMiddle(s: string, max: number): string {
  if (s.length <= max) return s;
  if (max <= 3) return `${s.slice(0, Math.max(1, max - 1))}…`;
  const keep = max - 1;
  const head = Math.ceil(keep * 0.55);
  return `${s.slice(0, head)}…${s.slice(s.length - (keep - head))}`;
}

export interface SankeyFlowProps {
  nodes: FlowNode[];
  links: FlowLink[];
  direction: 'after' | 'before';
  /** What step 0 is when no anchor was given. */
  hasAnchor: boolean;
  /** Plural noun for what is being counted, e.g. "sessions". */
  noun?: string;
  /** Click / Enter on a real node (not exit, entry or other). */
  onPick?: (label: string) => void;
}

interface LNode extends FlowNode {
  col: number;
  x: number;
  y: number;
  h: number;
  muted: boolean;
  /** Links on the node's left / right side, in drawing order. */
  left: number[];
  right: number[];
}

interface LLink {
  /** Earlier in time (left) and later in time (right). */
  a: LNode;
  b: LNode;
  /** The API's `source`: the node nearer the anchor — the base of the percentage. */
  base: LNode;
  other: LNode;
  count: number;
  d: string;
  muted: boolean;
}

const NODE_W = 10;
const GAP = 10;
const MIN_H = 4;
const TOP = 24;
const BOTTOM = 6;
const CHAR_W = 6.65; // 11px IBM Plex Mono

const rank = (n: FlowNode) => (n.label === '(other)' ? 1 : n.label === '(exit)' || n.label === '(entry)' ? 2 : 0);

type Hover = { kind: 'node'; id: string } | { kind: 'link'; index: number } | null;

export function SankeyFlow({ nodes, links, direction, hasAnchor, noun = 'sessions', onPick }: SankeyFlowProps) {
  const [ref, size] = useElementSize<HTMLDivElement>();
  const [hover, setHover] = useState<Hover>(null);
  const width = Math.floor(size.width);

  // Colour follows the page / event, not its rank in a column: the same label keeps
  // its hue across every step. Past eight labels the rest draw in the neutral ink.
  const ranked = useMemo(() => {
    const totals = new Map<string, number>();
    for (const n of nodes) if (!isMutedLabel(n.label)) totals.set(n.label, (totals.get(n.label) ?? 0) + n.count);
    return [...totals.entries()].sort((x, y) => y[1] - x[1]).map(([label]) => label);
  }, [nodes]);
  const slotOf = useStableSlots(ranked);

  const layout = useMemo(() => {
    if (width < 120 || !nodes.length) return null;
    const maxStep = nodes.reduce((m, n) => Math.max(m, n.step), 0);
    const cols = maxStep + 1;
    const colOf = (step: number) => (direction === 'before' ? maxStep - step : step);
    const byCol: FlowNode[][] = Array.from({ length: cols }, () => []);
    for (const n of nodes) byCol[colOf(n.step)]?.push(n);
    for (const c of byCol) c.sort((x, y) => rank(x) - rank(y) || y.count - x.count || x.label.localeCompare(y.label));

    const rows = Math.max(...byCol.map((c) => c.length));
    const height = Math.max(280, Math.min(540, TOP + BOTTOM + rows * 46));
    const avail = height - TOP - BOTTOM;
    // The largest scale at which every column (with its gaps and minimum heights) still fits.
    const used = (s: number) => Math.max(...byCol.map((c) => c.reduce((sum, n) => sum + Math.max(MIN_H, n.count * s), 0) + GAP * Math.max(0, c.length - 1)));
    const maxTotal = Math.max(1, ...byCol.map((c) => c.reduce((s, n) => s + n.count, 0)));
    let lo = 0;
    let hi = avail / maxTotal;
    for (let i = 0; i < 30; i++) {
      const mid = (lo + hi) / 2;
      if (used(mid) <= avail) lo = mid;
      else hi = mid;
    }
    const scale = lo;

    // Each column needs room for its labels on the right of the node.
    const lastLabel = cols > 1 ? Math.max(84, Math.min(176, (width / cols) * 0.72)) : Math.min(260, width - NODE_W - 8);
    const pitch = cols > 1 ? (width - NODE_W - lastLabel) / (cols - 1) : 0;
    const labelSpace = cols > 1 ? Math.min(pitch - NODE_W - 16, 240) : lastLabel;

    const map = new Map<string, LNode>();
    const lnodes: LNode[] = [];
    byCol.forEach((c, col) => {
      let y = TOP;
      for (const n of c) {
        const h = Math.max(MIN_H, n.count * scale);
        const ln: LNode = { ...n, col, x: Math.round(col * pitch), y, h, muted: isMutedLabel(n.label), left: [], right: [] };
        y += h + GAP;
        map.set(n.id, ln);
        lnodes.push(ln);
      }
    });

    const raw: { a: LNode; b: LNode; base: LNode; other: LNode; count: number }[] = [];
    for (const l of links) {
      const s = map.get(l.source);
      const t = map.get(l.target);
      if (!s || !t || s.col === t.col || !(l.count > 0)) continue;
      const [a, b] = s.col < t.col ? [s, t] : [t, s];
      raw.push({ a, b, base: s, other: t, count: l.count });
    }
    // Stack ribbons on each side in the vertical order of their far end, so they do not cross needlessly.
    raw.forEach((l, i) => {
      l.a.right.push(i);
      l.b.left.push(i);
    });
    for (const n of lnodes) {
      n.right.sort((i, j) => raw[i].b.y - raw[j].b.y);
      n.left.sort((i, j) => raw[i].a.y - raw[j].a.y);
    }
    const span = new Map<string, [number, number]>(); // `${index}|a` / `${index}|b` → [top, bottom]
    for (const n of lnodes) {
      for (const [side, list] of [['a', n.right], ['b', n.left]] as const) {
        const total = Math.max(n.count, list.reduce((s, i) => s + raw[i].count, 0)) || 1;
        let y = n.y;
        for (const i of list) {
          const h = (raw[i].count / total) * n.h;
          span.set(`${i}|${side}`, [y, y + h]);
          y += h;
        }
      }
    }
    const llinks: LLink[] = raw.map((l, i) => {
      const [t0, b0] = span.get(`${i}|a`)!;
      const [t1, b1] = span.get(`${i}|b`)!;
      const x0 = l.a.x + NODE_W;
      const x1 = l.b.x;
      const mx = (x0 + x1) / 2;
      // Keep hairline flows visible.
      const e0 = Math.max(b0, t0 + 0.75);
      const e1 = Math.max(b1, t1 + 0.75);
      const f = (v: number) => v.toFixed(1);
      const d = `M${x0},${f(t0)} C${f(mx)},${f(t0)} ${f(mx)},${f(t1)} ${x1},${f(t1)} L${x1},${f(e1)} C${f(mx)},${f(e1)} ${f(mx)},${f(e0)} ${x0},${f(e0)} Z`;
      return { ...l, d, muted: l.a.muted };
    });

    return { cols, maxStep, colOf, height, pitch, labelSpace, lastLabel, lnodes, llinks, map };
  }, [nodes, links, width, direction]);

  if (!layout) return <div className="sk" ref={ref} style={{ minHeight: 280 }} />;
  const { lnodes, llinks } = layout;

  const related = (() => {
    if (!hover) return null;
    const ns = new Set<string>();
    const ls = new Set<number>();
    if (hover.kind === 'node') {
      ns.add(hover.id);
      llinks.forEach((l, i) => {
        if (l.a.id === hover.id || l.b.id === hover.id) {
          ls.add(i);
          ns.add(l.a.id);
          ns.add(l.b.id);
        }
      });
    } else {
      const l = llinks[hover.index];
      if (l) {
        ls.add(hover.index);
        ns.add(l.a.id);
        ns.add(l.b.id);
      }
    }
    return { ns, ls };
  })();

  const color = (n: LNode) => (n.muted ? 'var(--ink-4)' : seriesVar(slotOf(n.label)));
  const colTotal = (col: number) => lnodes.reduce((s, n) => (n.col === col ? s + n.count : s), 0);
  const stepName = (step: number) =>
    step === 0
      ? hasAnchor ? 'Anchor' : direction === 'after' ? 'Session start' : 'Session end'
      : direction === 'after' ? `Step +${step}` : `Step −${step}`;
  const verb = direction === 'after' ? 'went on to' : 'came from';

  const nodeTip = (n: LNode, x: number, y: number) => {
    const total = colTotal(n.col);
    // Links whose percentage base is the node nearer the anchor.
    const inbound = llinks.filter((l) => l.other.id === n.id).sort((p, q) => q.count - p.count);
    const rows = [
      { color: color(n), value: n.count.toLocaleString('en-US'), name: noun },
      ...(total > n.count ? [{ value: formatRatio(n.count / total), name: n.step === 0 ? `of ${noun} at ${stepName(0).toLowerCase()}` : `of ${stepName(n.step).toLowerCase()}` }] : []),
      ...inbound.slice(0, 5).map((l) => ({
        color: color(l.base),
        value: formatRatio(l.base.count > 0 ? l.count / l.base.count : null),
        name: `of ${truncateMiddle(l.base.label, 34)} ${direction === 'after' ? 'continue here' : 'arrive from here'}`,
      })),
    ];
    tipShow(x, y, `${stepName(n.step)} · ${n.label}`, rows);
  };
  const linkTip = (l: LLink, x: number, y: number) =>
    tipShow(x, y, `${l.a.label} → ${l.b.label}`, [
      { color: color(l.a), value: l.count.toLocaleString('en-US'), name: noun },
      { value: formatRatio(l.base.count > 0 ? l.count / l.base.count : null), name: `of ${truncateMiddle(l.base.label, 34)} ${verb} ${truncateMiddle(l.other.label, 34)}` },
    ]);

  const maxChars = (n: LNode) => Math.max(4, Math.floor(((n.col === layout.cols - 1 ? layout.lastLabel : layout.labelSpace) - 8) / CHAR_W));

  return (
    <div className="sk" ref={ref}>
      <svg
        width={width}
        height={layout.height}
        className={hover ? 'is-hovering' : undefined}
        role="group"
        aria-label={`Flow diagram, ${layout.cols} steps`}
        onPointerLeave={() => {
          setHover(null);
          tipHide();
        }}
      >
        {Array.from({ length: layout.cols }, (_, col) => {
          const step = direction === 'before' ? layout.maxStep - col : col;
          return (
            <text key={col} className="sk__col" x={Math.round(col * layout.pitch)} y={12}>
              {stepName(step)}
            </text>
          );
        })}

        <g>
          {llinks.map((l, i) => (
            <path
              key={`${l.a.id}>${l.b.id}`}
              className={`sk__link${l.muted ? ' sk__link--muted' : ''}${related ? (related.ls.has(i) ? ' is-on' : ' is-off') : ''}`}
              d={l.d}
              fill={color(l.a)}
              onPointerMove={(e) => {
                setHover((h) => (h?.kind === 'link' && h.index === i ? h : { kind: 'link', index: i }));
                linkTip(l, e.clientX, e.clientY);
              }}
            />
          ))}
        </g>

        <g>
          {lnodes.map((n) => {
            const pickable = !!onPick && !n.muted && !(hasAnchor && n.step === 0);
            const chars = maxChars(n);
            const count = formatShort(n.count);
            const label = truncateMiddle(n.label, Math.max(4, chars - count.length - 1));
            const off = related && !related.ns.has(n.id);
            return (
              <g
                key={n.id}
                className={`sk__node${n.muted ? ' sk__node--muted' : ''}${pickable ? ' is-click' : ''}${off ? ' is-off' : ''}`}
                tabIndex={0}
                role={pickable ? 'button' : 'img'}
                aria-label={`${stepName(n.step)}: ${n.label}, ${n.count.toLocaleString('en-US')} ${noun}${pickable ? '. Press Enter to make it the anchor' : ''}`}
                onPointerMove={(e) => {
                  setHover((h) => (h?.kind === 'node' && h.id === n.id ? h : { kind: 'node', id: n.id }));
                  nodeTip(n, e.clientX, e.clientY);
                }}
                onFocus={(e) => {
                  setHover({ kind: 'node', id: n.id });
                  const r = e.currentTarget.getBoundingClientRect();
                  nodeTip(n, r.left + r.width / 2, r.top + r.height / 2);
                }}
                onBlur={() => {
                  setHover(null);
                  tipHide();
                }}
                onClick={pickable ? () => onPick(n.label) : undefined}
                onKeyDown={pickable ? (e) => (e.key === 'Enter' || e.key === ' ') && (e.preventDefault(), onPick(n.label)) : undefined}
              >
                {/* Hit areas: the bar (never thinner than 14px) and the label beside it — not the ribbons behind a tall node. */}
                <rect className="sk__hit" x={n.x - 2} y={n.y - Math.max(0, (14 - n.h) / 2)} width={NODE_W + 6} height={Math.max(14, n.h)} />
                <rect className="sk__hit" x={n.x + NODE_W} y={n.y + n.h / 2 - 8} width={8 + (label.length + count.length + 1) * CHAR_W} height={16} />
                <rect className="sk__bar" x={n.x} y={n.y} width={NODE_W} height={n.h} rx={Math.min(2, n.h / 2)} fill={color(n)} />
                <text className="sk__label" x={n.x + NODE_W + 6} y={n.y + n.h / 2} dy="0.34em">
                  {label}
                  <tspan className="sk__count" dx="6">{count}</tspan>
                </text>
              </g>
            );
          })}
        </g>
      </svg>
    </div>
  );
}
