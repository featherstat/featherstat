// The categorical palette: eight hues in a fixed order (the order is what keeps
// neighbours distinguishable under colour-vision deficiency), stepped separately
// for each theme. Mirrors --series-1..8 in styles/tokens.css.
import { useRef } from 'react';
import type { Theme } from '../store/ui';

export const SERIES: Record<Theme, readonly string[]> = {
  light: ['#2a78d6', '#eb6834', '#1baf7a', '#eda100', '#e87ba4', '#008300', '#6250d6', '#e34948'],
  dark: ['#3987e5', '#d95926', '#199e70', '#c98500', '#d55181', '#0ca30c', '#9085e9', '#e66767'],
};

/** Past the eighth series there is no ninth hue: the tail is drawn in neutral ink. */
export const OVERFLOW: Record<Theme, string> = { light: '#8390a4', dark: '#667186' };

export const SLOTS = 8;

/** Canvas colour for a slot. */
export function seriesHex(slot: number, theme: Theme): string {
  return slot >= 0 && slot < SLOTS ? SERIES[theme][slot] : OVERFLOW[theme];
}

/** CSS colour for a slot (follows the theme without re-rendering). */
export function seriesVar(slot: number): string {
  return slot >= 0 && slot < SLOTS ? `var(--series-${slot + 1})` : 'var(--series-overflow)';
}

/** Sequential blue ramp, light → dark. On a dark surface it is read in reverse so "near zero" recedes. */
export const SEQUENTIAL = [
  '#cde2fb', '#b7d3f6', '#9ec5f4', '#86b6ef', '#6da7ec', '#5598e7', '#3987e5',
  '#2a78d6', '#256abf', '#1c5cab', '#184f95', '#104281', '#0d366b',
] as const;

export function sequentialSteps(theme: Theme, steps: number): string[] {
  const ramp = theme === 'dark' ? [...SEQUENTIAL].reverse().slice(1, 10) : SEQUENTIAL.slice(1, 12);
  const out: string[] = [];
  for (let i = 0; i < steps; i++) out.push(ramp[Math.round((i * (ramp.length - 1)) / Math.max(1, steps - 1))]);
  return out;
}

export function withAlpha(hex: string, alpha: number): string {
  const n = parseInt(hex.slice(1), 16);
  return `rgba(${(n >> 16) & 255}, ${(n >> 8) & 255}, ${n & 255}, ${alpha})`;
}

/** Blend `hex` over `surface` — an opaque stand-in for a translucent fill, so stacked areas do not multiply. */
export function mix(hex: string, surface: string, amount: number): string {
  const a = parseInt(hex.slice(1), 16);
  const b = parseInt(surface.slice(1), 16);
  const ch = (shift: number) => Math.round(((a >> shift) & 255) * amount + ((b >> shift) & 255) * (1 - amount));
  return `rgb(${ch(16)}, ${ch(8)}, ${ch(0)})`;
}

/**
 * Colour follows the entity, not its rank: once an id has a slot it keeps it for
 * the life of the component, however the series are re-ordered on refresh.
 */
export function useStableSlots(ids: readonly string[]): (id: string) => number {
  const ref = useRef(new Map<string, number>());
  const map = ref.current;
  // Forget everything when the set is replaced wholesale (a different query).
  if (map.size && !ids.some((id) => map.has(id))) map.clear();
  for (const id of ids) {
    if (map.has(id)) continue;
    const used = new Set(map.values());
    let slot = 0;
    while (used.has(slot)) slot++;
    map.set(id, slot);
  }
  // Release slots of ids that left, so a long-running live view does not drift into the overflow colour.
  if (map.size > ids.length + 16) {
    const keep = new Set(ids);
    for (const k of [...map.keys()]) if (!keep.has(k)) map.delete(k);
  }
  return (id) => map.get(id) ?? SLOTS;
}
