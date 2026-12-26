// A dense, sortable table with a sticky header. Rows are arrays, the way the API returns them.
import { useMemo, useState, type ReactNode } from 'react';
import { formatCell } from '../lib/format';
import { Icon } from './Icon';
import { Empty } from './States';

export interface DataColumn {
  /** Unique key (column name). */
  key: string;
  label?: string;
  /** Small type tag next to the header (SQL column types). */
  type?: string;
  align?: 'left' | 'right';
  /** Custom cell renderer; receives the raw value and the whole row. */
  render?: (value: unknown, row: unknown[], rowIndex: number) => ReactNode;
  sortable?: boolean;
  /** Monospace cells. */
  mono?: boolean;
  width?: number | string;
}

export interface DataTableProps {
  columns: DataColumn[];
  rows: unknown[][];
  /** Client-side sorting by clicking headers. */
  sortable?: boolean;
  initialSort?: { index: number; dir: 'asc' | 'desc' } | null;
  onRowClick?: (row: unknown[], index: number) => void;
  /** Rows rendered before "show more" (keeps huge results fast). */
  pageSize?: number;
  dense?: boolean;
  emptyTitle?: string;
  /** Show a leading row-number column. */
  numbered?: boolean;
}

function compare(a: unknown, b: unknown): number {
  const an = a === null || a === undefined || a === '';
  const bn = b === null || b === undefined || b === '';
  if (an || bn) return an === bn ? 0 : an ? 1 : -1;
  if (typeof a === 'number' && typeof b === 'number') return a - b;
  if (typeof a === 'boolean' && typeof b === 'boolean') return Number(a) - Number(b);
  const as = typeof a === 'object' ? JSON.stringify(a) : String(a);
  const bs = typeof b === 'object' ? JSON.stringify(b) : String(b);
  return as.localeCompare(bs, undefined, { numeric: true, sensitivity: 'base' });
}

export function DataTable({
  columns, rows, sortable = true, initialSort = null, onRowClick, pageSize = 200, dense = false,
  emptyTitle = 'No rows', numbered = false,
}: DataTableProps) {
  const [sort, setSort] = useState(initialSort);
  const [shown, setShown] = useState(pageSize);

  const sorted = useMemo(() => {
    if (!sort || sort.index >= columns.length) return rows.map((r, i) => ({ r, i }));
    const k = sort.dir === 'asc' ? 1 : -1;
    return rows
      .map((r, i) => ({ r, i }))
      .sort((x, y) => {
        const c = compare(x.r[sort.index], y.r[sort.index]);
        // Empty cells stay at the bottom in both directions.
        const xe = x.r[sort.index] === null || x.r[sort.index] === undefined;
        const ye = y.r[sort.index] === null || y.r[sort.index] === undefined;
        if (xe !== ye) return xe ? 1 : -1;
        return c * k || x.i - y.i;
      });
  }, [rows, sort, columns.length]);

  const numeric = useMemo(
    () => columns.map((c, i) => c.align ?? (rows.slice(0, 20).every((r) => r[i] === null || typeof r[i] === 'number') && rows.length > 0 ? 'right' : 'left')),
    [columns, rows],
  );

  if (!columns.length) return <Empty title={emptyTitle} />;

  const click = (i: number) => {
    if (!sortable || columns[i].sortable === false) return;
    setSort((s) => (s?.index !== i ? { index: i, dir: numeric[i] === 'right' ? 'desc' : 'asc' } : s.dir === 'desc' ? { index: i, dir: 'asc' } : s.dir === 'asc' && numeric[i] !== 'right' ? { index: i, dir: 'desc' } : null));
  };

  return (
    <div className={`dtable${dense ? ' dtable--dense' : ''}`}>
      <table>
        <thead>
          <tr>
            {numbered && <th className="dtable__num" aria-label="Row" />}
            {columns.map((c, i) => {
              const active = sort?.index === i;
              const canSort = sortable && c.sortable !== false;
              return (
                <th
                  key={c.key + i}
                  className={`${numeric[i] === 'right' ? 'is-right' : ''}${canSort ? ' is-sortable' : ''}${active ? ' is-sorted' : ''}`}
                  style={c.width ? { width: c.width } : undefined}
                  aria-sort={active ? (sort!.dir === 'asc' ? 'ascending' : 'descending') : undefined}
                  onClick={canSort ? () => click(i) : undefined}
                >
                  <span className="dtable__th">
                    <span>{c.label ?? c.key}</span>
                    {c.type && <span className="dtable__type">{c.type}</span>}
                    {active && <Icon name={sort!.dir === 'asc' ? 'arrowUp' : 'arrowDown'} size={11} />}
                  </span>
                </th>
              );
            })}
          </tr>
        </thead>
        <tbody>
          {sorted.slice(0, shown).map(({ r, i }, n) => (
            <tr key={i} className={onRowClick ? 'is-click' : undefined} onClick={onRowClick ? () => onRowClick(r, i) : undefined}>
              {numbered && <td className="dtable__num">{n + 1}</td>}
              {columns.map((c, j) => (
                <td key={c.key + j} className={`${numeric[j] === 'right' ? 'is-right' : ''}${c.mono ? ' is-mono' : ''}${r[j] === null || r[j] === undefined ? ' is-null' : ''}`}>
                  {c.render ? c.render(r[j], r, i) : formatCell(r[j])}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
      {rows.length === 0 && <Empty title={emptyTitle} />}
      {sorted.length > shown && (
        <button type="button" className="dtable__more" onClick={() => setShown((s) => s + pageSize * 5)}>
          Showing {shown.toLocaleString('en-US')} of {sorted.length.toLocaleString('en-US')} rows: show more
        </button>
      )}
    </div>
  );
}
