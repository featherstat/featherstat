// The building blocks of the sentence: a floating panel, a searchable list, and the token that
// opens one. Keyboard: Tab moves between tokens, typing on a token opens its list with what
// was typed, arrows and Enter pick, Escape closes, Backspace removes a removable token.
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { fuzzyRank } from '../../lib/fuzzy';
import { useDismiss } from '../../lib/hooks';

export interface PopProps {
  anchor: React.RefObject<HTMLElement | null>;
  onClose: () => void;
  children: ReactNode;
  className?: string;
  label: string;
}

/** A panel floating under `anchor`, in a portal so nothing clips it. */
export function Pop({ anchor, onClose, children, className, label }: PopProps) {
  const panel = useRef<HTMLDivElement>(null);
  // Off-screen (not hidden) until placed: a hidden panel could not take focus.
  const [style, setStyle] = useState<CSSProperties>({ left: -9999, top: 0 });
  useDismiss(true, onClose, [anchor, panel]);
  // Escape closes this panel only — not the dialog it may be sitting in (the widget editor).
  const closeRef = useRef(onClose);
  closeRef.current = onClose;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== 'Escape' || e.defaultPrevented) return;
      e.preventDefault();
      e.stopPropagation();
      closeRef.current();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, []);
  useLayoutEffect(() => {
    const place = () => {
      if (!anchor.current || !panel.current) return;
      const a = anchor.current.getBoundingClientRect();
      const p = panel.current.getBoundingClientRect();
      const left = Math.max(8, Math.min(a.left, window.innerWidth - p.width - 8));
      let top = a.bottom + 4;
      if (top + p.height > window.innerHeight - 8 && a.top - p.height - 4 > 8) top = a.top - p.height - 4;
      setStyle({ left, top });
    };
    place();
    const ro = new ResizeObserver(place);
    if (panel.current) ro.observe(panel.current);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      ro.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor]);
  return createPortal(
    <div ref={panel} className={`popover sb-pop${className ? ` ${className}` : ''}`} style={style} role="dialog" aria-label={label}>
      {children}
    </div>,
    document.body,
  );
}

/** Move focus to the token before or after `from` in the same sentence. */
export function focusSibling(from: HTMLElement | null, dir: 1 | -1): void {
  const root = from?.closest('[data-sb-root]');
  if (!root || !from) return;
  const all = [...root.querySelectorAll<HTMLElement>('[data-sb-token]')].filter((el) => !el.hasAttribute('disabled'));
  const i = all.indexOf(from);
  all[i + dir]?.focus();
}

export interface PickOption {
  id: string;
  label: string;
  hint?: string;
  group?: string;
  keywords?: string[];
  /** A small tag at the right: "suggested". */
  badge?: string;
  selected?: boolean;
}

export interface PickerProps {
  options: PickOption[];
  onPick: (o: PickOption) => void;
  /** Tab or Escape: close and hand focus back. `tab` is +1 / -1 when Tab asked to move on. */
  onLeave: (tab?: 1 | -1) => void;
  initialQuery?: string;
  placeholder?: string;
  label: string;
  /** Offered when nothing matches: use the typed text itself. */
  freeText?: (q: string) => PickOption | null;
  empty?: string;
}

const MAX_SHOWN = 80;

export function Picker({ options, onPick, onLeave, initialQuery = '', placeholder = 'Search', label, freeText, empty = 'Nothing matches' }: PickerProps) {
  const [q, setQ] = useState(initialQuery);
  const [active, setActive] = useState(0);
  const listId = useId();
  const list = useRef<HTMLUListElement>(null);
  const input = useRef<HTMLInputElement>(null);

  const shown = useMemo(() => {
    const ranked = fuzzyRank(options, q, (o) => [o.label, ...(o.keywords ?? []), o.hint], MAX_SHOWN).map((r) => r.item);
    const free = q.trim() && freeText ? freeText(q.trim()) : null;
    if (free && !ranked.some((o) => o.id === free.id)) ranked.push(free);
    return ranked;
  }, [options, q, freeText]);
  // With no search the list keeps its groups; a search ranks across them.
  const grouped = !q.trim();

  useEffect(() => {
    const sel = grouped ? shown.findIndex((o) => o.selected) : -1;
    setActive(sel >= 0 ? sel : 0);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [q]);
  useEffect(() => {
    list.current?.querySelector('[data-active="true"]')?.scrollIntoView({ block: 'nearest' });
  }, [active]);
  useEffect(() => {
    const el = input.current;
    if (!el) return;
    el.focus();
    el.setSelectionRange(el.value.length, el.value.length);
  }, []);

  return (
    <div className="sb-pick">
      <input
        ref={input}
        className="input sb-pick__input"
        value={q}
        placeholder={placeholder}
        role="combobox"
        aria-label={label}
        aria-expanded="true"
        aria-controls={listId}
        aria-activedescendant={shown[active] ? `${listId}-${active}` : undefined}
        aria-autocomplete="list"
        spellCheck={false}
        autoComplete="off"
        onChange={(e) => setQ(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            setActive((a) => Math.min(shown.length - 1, a + 1));
          } else if (e.key === 'ArrowUp') {
            e.preventDefault();
            setActive((a) => Math.max(0, a - 1));
          } else if (e.key === 'Enter') {
            e.preventDefault();
            if (shown[active]) onPick(shown[active]);
          } else if (e.key === 'Escape') {
            e.preventDefault();
            e.stopPropagation();
            onLeave();
          } else if (e.key === 'Tab') {
            e.preventDefault();
            onLeave(e.shiftKey ? -1 : 1);
          }
        }}
      />
      <ul ref={list} id={listId} className="sb-pick__list" role="listbox" aria-label={label}>
        {shown.length === 0 && <li className="sb-pick__empty">{empty}</li>}
        {shown.map((o, i) => (
          <li key={o.id} role="presentation">
            {grouped && o.group && o.group !== shown[i - 1]?.group && <div className="sb-pick__group">{o.group}</div>}
            <div
              id={`${listId}-${i}`}
              role="option"
              aria-selected={!!o.selected}
              data-active={i === active}
              className={`sb-pick__opt${i === active ? ' is-active' : ''}${o.selected ? ' is-selected' : ''}`}
              onMouseEnter={() => setActive(i)}
              onMouseDown={(e) => e.preventDefault()}
              onClick={() => onPick(o)}
            >
              <span className="sb-pick__label">{o.label}</span>
              {o.badge && <span className="sb-pick__badge">{o.badge}</span>}
              {o.hint && <span className="sb-pick__hint">{o.hint}</span>}
            </div>
          </li>
        ))}
      </ul>
    </div>
  );
}

export interface TokenProps {
  /** What the token shows. */
  children: ReactNode;
  /** Read by screen readers: "Measure: pageviews". */
  ariaLabel: string;
  /** Renders the panel; `query` is what was typed on the token to open it. */
  panel: (p: { close: (tab?: 1 | -1) => void; query: string }) => ReactNode;
  panelLabel: string;
  panelClass?: string;
  /** Backspace / Delete on the token, and the × beside it. */
  onRemove?: () => void;
  removeLabel?: string;
  /** A lighter "add" token. */
  ghost?: boolean;
  className?: string;
  title?: string;
}

/** One bracket of the sentence: a button that opens a panel under itself. */
export function Token({ children, ariaLabel, panel, panelLabel, panelClass, onRemove, removeLabel, ghost, className, title }: TokenProps) {
  const [open, setOpen] = useState<{ query: string } | null>(null);
  const btn = useRef<HTMLButtonElement>(null);
  const wrap = useRef<HTMLSpanElement>(null);
  const close = (tab?: 1 | -1) => {
    setOpen(null);
    const el = btn.current;
    requestAnimationFrame(() => {
      // The token may be gone (a filter that was just removed) or replaced; focus what is there.
      if (el?.isConnected) {
        el.focus();
        if (tab) focusSibling(el, tab);
      }
    });
  };
  return (
    <span ref={wrap} className={`sb-token${ghost ? ' sb-token--ghost' : ''}${open ? ' is-open' : ''}${onRemove ? ' sb-token--removable' : ''}${className ? ` ${className}` : ''}`}>
      <button
        ref={btn}
        type="button"
        data-sb-token=""
        className="sb-token__btn"
        aria-haspopup="dialog"
        aria-expanded={!!open}
        aria-label={ariaLabel}
        title={title}
        onClick={() => setOpen((o) => (o ? null : { query: '' }))}
        onKeyDown={(e) => {
          if (e.ctrlKey || e.metaKey || e.altKey) return;
          if (e.key === 'ArrowDown') {
            e.preventDefault();
            setOpen({ query: '' });
          } else if ((e.key === 'Backspace' || e.key === 'Delete') && onRemove) {
            e.preventDefault();
            const el = btn.current;
            const root = el?.closest('[data-sb-root]');
            const all = root ? [...root.querySelectorAll<HTMLElement>('[data-sb-token]')] : [];
            const i = el ? all.indexOf(el) : -1;
            onRemove();
            requestAnimationFrame(() => {
              const now = root ? [...root.querySelectorAll<HTMLElement>('[data-sb-token]')] : [];
              (now[Math.max(0, i - 1)] ?? now[0])?.focus();
            });
          } else if (e.key.length === 1 && e.key !== ' ') {
            // typing on a token searches its list
            e.preventDefault();
            setOpen({ query: e.key });
          }
        }}
      >
        {children}
        {!ghost && <span className="sb-token__caret" aria-hidden="true">▾</span>}
      </button>
      {onRemove && (
        <button type="button" className="sb-token__x" tabIndex={-1} aria-label={removeLabel ?? `Remove ${ariaLabel}`} title="Remove" onClick={onRemove}>
          ×
        </button>
      )}
      {open && (
        <Pop anchor={wrap} onClose={() => setOpen(null)} className={panelClass} label={panelLabel}>
          {panel({ close, query: open.query })}
        </Pop>
      )}
    </span>
  );
}

export interface PickTokenProps extends Omit<TokenProps, 'panel' | 'panelLabel'> {
  options: PickOption[];
  onPick: (o: PickOption) => void;
  placeholder?: string;
  freeText?: PickerProps['freeText'];
  /** Keep the panel open after a pick (adding several). */
  keepOpen?: boolean;
  empty?: string;
}

/** A token whose panel is a searchable list. */
export function PickToken({ options, onPick, placeholder, freeText, keepOpen, empty, ...token }: PickTokenProps) {
  return (
    <Token
      {...token}
      panelLabel={token.ariaLabel}
      panel={({ close, query }) => (
        <Picker
          options={options}
          initialQuery={query}
          placeholder={placeholder}
          label={token.ariaLabel}
          freeText={freeText}
          empty={empty}
          onLeave={close}
          onPick={(o) => {
            onPick(o);
            if (!keepOpen) close();
          }}
        />
      )}
    />
  );
}
