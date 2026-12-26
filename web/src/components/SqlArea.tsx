// The SQL editor's text area with autocomplete: a list at the caret offering tables,
// columns, functions, keywords and, inside a quoted string, the values a column really has.
import { useCallback, useEffect, useId, useRef, useState, type KeyboardEvent, type RefObject } from 'react';
import { getValues } from '../api/client';
import { complete, valueSuggestion, type Catalog, type Completion, type Suggestion } from '../lib/sqlComplete';

interface Props {
  value: string;
  onChange: (v: string) => void;
  onRun: () => void;
  catalog: Catalog | null;
  range: { from: number; to: number };
  areaRef: RefObject<HTMLTextAreaElement | null>;
}

interface Menu extends Completion {
  x: number;
  y: number;
  active: number;
  loading?: boolean;
}

const KIND_MARK: Record<Suggestion['kind'], string> = { table: 'T', column: 'c', function: 'ƒ', keyword: 'k', snippet: '$', value: '=' };
const KIND_WORD: Record<Suggestion['kind'], string> = { table: 'table', column: 'column', function: 'function', keyword: 'keyword', snippet: 'shortcut', value: 'value' };
const MIRRORED = ['fontFamily', 'fontSize', 'fontWeight', 'lineHeight', 'letterSpacing', 'tabSize', 'paddingTop', 'paddingRight', 'paddingBottom', 'paddingLeft', 'borderTopWidth', 'borderLeftWidth', 'boxSizing', 'whiteSpace', 'wordBreak', 'overflowWrap'] as const;

/** Where the caret is, in pixels from the text area's top-left corner. */
function caretXY(el: HTMLTextAreaElement, pos: number): { x: number; y: number; line: number } {
  const cs = getComputedStyle(el);
  const div = document.createElement('div');
  for (const k of MIRRORED) div.style[k] = cs[k];
  div.style.position = 'absolute';
  div.style.visibility = 'hidden';
  div.style.whiteSpace = 'pre-wrap';
  div.style.overflowWrap = 'break-word';
  div.style.width = `${el.clientWidth}px`;
  div.textContent = el.value.slice(0, pos);
  const mark = document.createElement('span');
  mark.textContent = '​';
  div.appendChild(mark);
  document.body.appendChild(div);
  const line = parseFloat(cs.lineHeight) || 20;
  const out = { x: mark.offsetLeft - el.scrollLeft, y: mark.offsetTop - el.scrollTop, line };
  div.remove();
  return out;
}

export function SqlArea({ value, onChange, onRun, catalog, range, areaRef }: Props) {
  const [menu, setMenu] = useState<Menu | null>(null);
  const listId = useId();
  const lookup = useRef<AbortController | null>(null);
  const timer = useRef<number | undefined>(undefined);
  const list = useRef<HTMLUListElement>(null);

  const close = useCallback(() => {
    lookup.current?.abort();
    window.clearTimeout(timer.current);
    setMenu(null);
  }, []);

  useEffect(() => close, [close]);

  const refresh = useCallback(
    (forced = false) => {
      const el = areaRef.current;
      if (!el || !catalog || el.selectionStart !== el.selectionEnd) return close();
      const pos = el.selectionStart;
      const c = complete(el.value, pos, catalog, forced);
      lookup.current?.abort();
      window.clearTimeout(timer.current);
      if (!c || (!c.items.length && !c.values)) return setMenu(null);
      const at = caretXY(el, c.from);
      const place = { x: Math.max(4, Math.min(at.x, el.clientWidth - 300)), y: at.y + at.line + 2 };
      if (!c.values) return setMenu({ ...c, ...place, active: c.passive ? -1 : 0 });
      // values come from the server: keep what is showing until they arrive
      const v = c.values;
      setMenu((m) => ({ ...c, ...place, active: 0, items: m?.values ? m.items : [], loading: true }));
      timer.current = window.setTimeout(() => {
        const ac = new AbortController();
        lookup.current = ac;
        getValues({ dataset: v.dataset, field: v.field, q: v.q || undefined, from: range.from, to: range.to, limit: 10 }, ac.signal)
          .then((r) => {
            if (ac.signal.aborted) return;
            const items = r.values.filter((x) => x.value !== null && x.value !== '' && String(x.value) !== v.q).map((x) => valueSuggestion(String(x.value), x.count));
            setMenu(items.length ? { ...c, ...place, active: 0, items } : null);
          })
          .catch(() => {
            if (!ac.signal.aborted) setMenu(null);
          });
      }, 120);
    },
    [areaRef, catalog, range.from, range.to, close],
  );

  const accept = (s: Suggestion) => {
    const el = areaRef.current;
    if (!el || !menu) return;
    let text = s.insert;
    let caret = text.indexOf('|');
    if (caret >= 0) text = text.replace('|', '');
    let end = menu.to;
    if (s.kind === 'value') {
      // close the string, or step over a quote that is already there
      if (el.value[end] === "'") end += 1;
      text += "'";
    } else if (s.kind === 'function' && el.value[end] === '(') {
      text = s.label;
      caret = -1;
    }
    const landing = menu.from + (caret >= 0 ? caret : text.length);
    el.focus();
    el.setSelectionRange(menu.from, end);
    // insertText keeps the browser's undo history; fall back to setting the value
    if (!document.execCommand('insertText', false, text)) onChange(el.value.slice(0, menu.from) + text + el.value.slice(end));
    close();
    requestAnimationFrame(() => {
      el.setSelectionRange(landing, landing);
      refresh();
    });
  };

  const insertPlain = (text: string) => {
    const el = areaRef.current;
    if (!el) return;
    if (!document.execCommand('insertText', false, text)) {
      const a = el.selectionStart;
      onChange(el.value.slice(0, a) + text + el.value.slice(el.selectionEnd));
      requestAnimationFrame(() => el.setSelectionRange(a + text.length, a + text.length));
    }
  };

  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>) => {
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      close();
      onRun();
      return;
    }
    if (e.key === ' ' && e.ctrlKey) {
      e.preventDefault();
      refresh(true);
      return;
    }
    if (menu && menu.items.length) {
      const n = menu.items.length;
      if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
        e.preventDefault();
        const at = menu.active < 0 ? (e.key === 'ArrowDown' ? 0 : n - 1) : (menu.active + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
        setMenu({ ...menu, active: at });
        return;
      }
      // a list that opened by itself does not take Enter or Tab until something is chosen
      if (menu.active >= 0 && (e.key === 'Enter' || e.key === 'Tab') && !e.shiftKey && !e.altKey) {
        e.preventDefault();
        accept(menu.items[menu.active]);
        return;
      }
    }
    if (menu && e.key === 'Escape') {
      e.preventDefault();
      close();
      return;
    }
    if (e.key === 'Tab' && !e.shiftKey && !e.altKey) {
      e.preventDefault();
      insertPlain('  ');
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowRight' || e.key === 'Home' || e.key === 'End' || e.key === 'PageUp' || e.key === 'PageDown') {
      close();
    }
  };

  useEffect(() => {
    list.current?.querySelector('.is-active')?.scrollIntoView({ block: 'nearest' });
  }, [menu?.active]);

  const showing = menu && menu.items.length > 0;
  return (
    <div className="sql__areawrap">
      <textarea
        ref={areaRef}
        className="sql__area"
        value={value}
        spellCheck={false}
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        aria-label="SQL"
        aria-autocomplete="list"
        aria-controls={showing ? listId : undefined}
        aria-activedescendant={showing && menu.active >= 0 ? `${listId}-${menu.active}` : undefined}
        placeholder="select …"
        onChange={(e) => {
          onChange(e.target.value);
          // read the caret after React has applied the new value
          requestAnimationFrame(() => refresh());
        }}
        onKeyDown={onKeyDown}
        onBlur={close}
        onScroll={close}
        onMouseDown={close}
      />
      {showing && (
        <ul ref={list} id={listId} className="sqlac" role="listbox" aria-label="Suggestions" style={{ left: menu.x, top: menu.y }}>
          {menu.items.map((s, i) => (
            <li
              key={s.kind + s.label}
              id={`${listId}-${i}`}
              role="option"
              aria-selected={i === menu.active}
              className={i === menu.active ? 'is-active' : ''}
              // mousedown, not click: the text area must not lose focus first
              onMouseDown={(e) => {
                e.preventDefault();
                accept(s);
              }}
              onMouseEnter={() => setMenu((m) => (m ? { ...m, active: i } : m))}
            >
              <span className={`sqlac__kind sqlac__kind--${s.kind}`} title={KIND_WORD[s.kind]} aria-hidden="true">{KIND_MARK[s.kind]}</span>
              <span className="sqlac__label">{s.label}</span>
              {s.detail && <span className="sqlac__detail">{s.detail}</span>}
            </li>
          ))}
          <li className="sqlac__hint" aria-hidden="true">{menu.active < 0 ? 'What can come next · ↓ to choose · Esc close' : '↑↓ choose · Tab or ↵ insert · Esc close'}</li>
        </ul>
      )}
    </div>
  );
}
