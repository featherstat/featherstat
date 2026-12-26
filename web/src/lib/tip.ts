// One floating tooltip shared by the DOM / SVG charts (bars, donut, map, histogram…).
// Built with textContent only: labels come from user data.

export interface TipRow {
  /** Colour of the mark this row describes. */
  color?: string;
  value: string;
  name?: string;
}

let el: HTMLDivElement | null = null;

export function tipShow(x: number, y: number, head: string, rows: TipRow[]): void {
  if (!el) {
    el = document.createElement('div');
    el.className = 'chart-tip';
    document.body.appendChild(el);
  }
  el.textContent = '';
  if (head) {
    const h = document.createElement('div');
    h.className = 'chart-tip__head';
    h.textContent = head;
    el.appendChild(h);
  }
  for (const r of rows) {
    const row = document.createElement('div');
    row.className = 'chart-tip__row';
    if (r.color) {
      const key = document.createElement('i');
      key.className = 'chart-tip__key';
      key.style.background = r.color;
      row.appendChild(key);
    }
    const val = document.createElement('b');
    val.textContent = r.value;
    row.appendChild(val);
    if (r.name) {
      const name = document.createElement('span');
      name.className = 'chart-tip__name';
      name.textContent = r.name;
      row.appendChild(name);
    }
    el.appendChild(row);
  }
  el.style.display = 'block';
  const w = el.offsetWidth;
  const h = el.offsetHeight;
  let left = x + 14;
  if (left + w > window.innerWidth - 8) left = x - w - 14;
  let top = y + 14;
  if (top + h > window.innerHeight - 8) top = y - h - 10;
  el.style.left = `${Math.max(8, left)}px`;
  el.style.top = `${Math.max(8, top)}px`;
}

export function tipHide(): void {
  if (el) el.style.display = 'none';
}

/** Props for a mark that shows the shared tooltip on hover and keyboard focus. */
export function tipProps(head: string, rows: () => TipRow[]) {
  return {
    onPointerMove: (e: React.PointerEvent) => tipShow(e.clientX, e.clientY, head, rows()),
    onPointerLeave: tipHide,
    onFocus: (e: React.FocusEvent) => {
      const r = (e.currentTarget as Element).getBoundingClientRect();
      tipShow(r.left + r.width / 2, r.top + r.height / 2, head, rows());
    },
    onBlur: tipHide,
  };
}
