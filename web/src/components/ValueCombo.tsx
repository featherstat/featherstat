// A text input with autocomplete from GET /api/values for one field (most frequent first).
// Looks like FilterInput (same classes) but holds a single plain value, not a filter.
import { useEffect, useRef, useState } from 'react';
import { getValues } from '../api/client';
import { formatShort } from '../lib/format';
import { useTime } from '../store/time';

export interface ValueComboProps {
  dataset: string;
  field: string;
  value: string;
  /** Called while typing and when a suggestion is picked. */
  onChange: (v: string) => void;
  placeholder?: string;
  ariaLabel?: string;
  className?: string;
  /** Extra filter-less context is not supported by /api/values; suggestions cover the global window. */
  limit?: number;
}

export function ValueCombo({ dataset, field, value, onChange, placeholder, ariaLabel, className, limit = 12 }: ValueComboProps) {
  const [open, setOpen] = useState(false);
  const [active, setActive] = useState(-1);
  const [items, setItems] = useState<{ value: string; count: number }[]>([]);
  const input = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) return;
    const ac = new AbortController();
    const t = setTimeout(() => {
      const { from, to } = useTime.getState();
      getValues({ dataset, field, q: value || undefined, from, to, limit }, ac.signal).then(
        (res) => setItems((res.values ?? []).filter((v) => v.value !== null && v.value !== '').map((v) => ({ value: String(v.value), count: v.count }))),
        () => setItems([]),
      );
    }, 120);
    return () => {
      clearTimeout(t);
      ac.abort();
    };
  }, [open, dataset, field, value, limit]);

  useEffect(() => setActive(-1), [value, open]);

  const pick = (v: string) => {
    onChange(v);
    setOpen(false);
    input.current?.blur();
  };

  return (
    <div className={`filter${className ? ` ${className}` : ''}`}>
      <input
        ref={input}
        className="input input--mono filter__input"
        type="text"
        value={value}
        placeholder={placeholder}
        aria-label={ariaLabel}
        aria-autocomplete="list"
        aria-expanded={open && items.length > 0}
        spellCheck={false}
        autoComplete="off"
        autoCapitalize="off"
        onChange={(e) => {
          onChange(e.target.value);
          setOpen(true);
        }}
        onFocus={() => setOpen(true)}
        onBlur={() => setOpen(false)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown' && items.length) {
            e.preventDefault();
            setOpen(true);
            setActive((a) => (a + 1) % items.length);
          } else if (e.key === 'ArrowUp' && items.length) {
            e.preventDefault();
            setActive((a) => (a <= 0 ? items.length - 1 : a - 1));
          } else if (e.key === 'Enter') {
            if (open && active >= 0 && items[active]) {
              e.preventDefault();
              pick(items[active].value);
            } else setOpen(false);
          } else if (e.key === 'Escape' && open) {
            e.preventDefault();
            e.stopPropagation();
            setOpen(false);
          }
        }}
      />
      {value && (
        <button type="button" className="filter__clear" aria-label="Clear" tabIndex={-1} onMouseDown={(e) => e.preventDefault()} onClick={() => onChange('')}>
          ×
        </button>
      )}
      {open && items.length > 0 && (
        <ul className="filter__list" role="listbox">
          {items.map((it, i) => (
            <li
              key={it.value}
              role="option"
              aria-selected={i === active}
              className={`filter__opt${i === active ? ' is-active' : ''}`}
              onMouseDown={(e) => {
                e.preventDefault();
                pick(it.value);
              }}
              onMouseEnter={() => setActive(i)}
            >
              <span className="filter__text">{it.value}</span>
              <span className="filter__hint">{formatShort(it.count)}</span>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
