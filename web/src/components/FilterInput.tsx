// The filter language input (API.md §2) with autocomplete: field names while you
// type a word, values from /api/values once you have typed `field:`.
import { useEffect, useMemo, useRef, useState } from 'react';
import { getValues } from '../api/client';
import type { SchemaDataset } from '../api/types';
import { formatShort } from '../lib/format';
import { quoteValue } from '../lib/vars';
import { useTime } from '../store/time';

export interface FilterInputProps {
  value: string;
  onChange: (v: string) => void;
  /** The dataset whose fields and values are suggested. Without it the input is plain text. */
  dataset?: SchemaDataset | null;
  placeholder?: string;
  /** Template variable names offered after `field:` as `$name`. */
  variables?: string[];
  /** Called on Enter when no suggestion is highlighted. */
  onSubmit?: () => void;
  ariaLabel?: string;
  autoFocus?: boolean;
  className?: string;
}

interface Suggestion {
  /** Text shown. */
  text: string;
  /** Replacement for the token being typed. */
  insert: string;
  hint?: string;
  kind: 'field' | 'value' | 'var' | 'key';
}

interface Token {
  start: number;
  end: number;
  neg: string;
  field: string | null;
  partial: string;
}

/** The term under the caret: from the last unquoted space or parenthesis up to the caret. */
function tokenAt(text: string, caret: number): Token {
  let start = 0;
  let inQuote = false;
  for (let i = 0; i < caret; i++) {
    const ch = text[i];
    if (ch === '"') inQuote = !inQuote;
    else if (!inQuote && (ch === ' ' || ch === '(')) start = i + 1;
  }
  let raw = text.slice(start, caret);
  let neg = '';
  if (raw.startsWith('-')) {
    neg = '-';
    raw = raw.slice(1);
  }
  const colon = raw.indexOf(':');
  if (colon < 0) return { start, end: caret, neg, field: null, partial: raw };
  return { start, end: caret, neg, field: raw.slice(0, colon), partial: raw.slice(colon + 1).replace(/^(>=|<=|>|<)/, '').replace(/^"/, '') };
}

const KEYWORDS = new Set(['AND', 'OR', 'NOT']);

export function FilterInput({
  value, onChange, dataset, placeholder = 'Filter…  e.g. country:IN -device:bot', variables, onSubmit, ariaLabel = 'Filter', autoFocus, className,
}: FilterInputProps) {
  const input = useRef<HTMLInputElement>(null);
  const [open, setOpen] = useState(false);
  const [caret, setCaret] = useState(0);
  const [active, setActive] = useState(-1);
  const [remote, setRemote] = useState<{ key: string; items: Suggestion[] }>({ key: '', items: [] });

  const token = useMemo(() => tokenAt(value, Math.min(caret, value.length)), [value, caret]);
  const jsonPrefix = dataset?.json_field ? `${dataset.json_field}.` : null;
  const wantsKeys = !!jsonPrefix && token.field === null && token.partial.startsWith(jsonPrefix);
  const remoteKey = !dataset || !open
    ? ''
    : token.field !== null
      ? `v|${dataset.name}|${token.field}|${token.partial}`
      : wantsKeys
        ? `k|${dataset.name}|${dataset.json_field}`
        : '';

  // Values (or json keys) come from the server, debounced.
  useEffect(() => {
    if (!remoteKey || !dataset) return;
    const ac = new AbortController();
    const t = setTimeout(() => {
      const { from, to } = useTime.getState();
      const isKeys = remoteKey.startsWith('k|');
      getValues(
        isKeys
          ? { dataset: dataset.name, field: dataset.json_field!, from, to, limit: 50 }
          : { dataset: dataset.name, field: token.field!, q: token.partial || undefined, from, to, limit: 12 },
        ac.signal,
      ).then(
        (res) =>
          setRemote({
            key: remoteKey,
            items: (res.values ?? []).map((v) => {
              const s = v.value === null ? '' : String(v.value);
              return isKeys
                ? { text: `${dataset.json_field}.${s}`, insert: `${dataset.json_field}.${s}:`, hint: formatShort(v.count), kind: 'key' as const }
                : { text: s === '' ? '(empty)' : s, insert: quoteValue(s), hint: formatShort(v.count), kind: 'value' as const };
            }),
          }),
        () => setRemote({ key: remoteKey, items: [] }),
      );
    }, 120);
    return () => {
      clearTimeout(t);
      ac.abort();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [remoteKey]);

  const suggestions = useMemo<Suggestion[]>(() => {
    if (!dataset || !open) return [];
    if (token.field !== null) {
      const vars = (variables ?? [])
        .filter((v) => `$${v}`.startsWith(token.partial) || token.partial === '')
        .map((v) => ({ text: `$${v}`, insert: `$${v}`, hint: 'variable', kind: 'var' as const }));
      const items = remote.key === remoteKey ? remote.items : [];
      const any: Suggestion[] = token.partial === '' ? [{ text: '*', insert: '*', hint: 'is set', kind: 'value' }] : [];
      return [...items, ...vars, ...any].slice(0, 14);
    }
    if (wantsKeys) {
      const p = token.partial.toLowerCase();
      return (remote.key === remoteKey ? remote.items : []).filter((s) => s.text.toLowerCase().startsWith(p)).slice(0, 14);
    }
    const p = token.partial.toLowerCase();
    if (KEYWORDS.has(token.partial)) return [];
    const fields: Suggestion[] = dataset.fields
      .filter((f) => f.type !== 'id' || p.length > 0)
      .map((f) => ({ text: f.name, insert: `${f.name}:`, hint: f.type === 'number' ? 'number' : f.label !== f.name ? f.label : undefined, kind: 'field' as const }));
    if (jsonPrefix) fields.push({ text: `${jsonPrefix}…`, insert: jsonPrefix, hint: 'free-form key', kind: 'key' });
    // by key, then by label: typing "proj" finds `site` (Project), "source" finds `origin` (Source) too
    const starts = fields.filter((f) => f.text.toLowerCase().startsWith(p));
    const contains = p ? fields.filter((f) => !f.text.toLowerCase().startsWith(p) && (f.text.toLowerCase().includes(p) || (f.kind === 'field' && (f.hint ?? '').toLowerCase().includes(p)))) : [];
    return [...starts, ...contains].slice(0, 14);
  }, [dataset, open, token, remote, remoteKey, variables, wantsKeys, jsonPrefix]);

  useEffect(() => setActive(-1), [token.field, token.partial]);

  const accept = (s: Suggestion) => {
    const el = input.current;
    const keepPrefix = token.field !== null;
    const head = value.slice(0, token.start);
    const rawToken = value.slice(token.start, token.end);
    const prefix = keepPrefix ? rawToken.slice(0, rawToken.indexOf(':') + 1) + (/^(>=|<=|>|<)/.exec(rawToken.slice(rawToken.indexOf(':') + 1))?.[0] ?? '') : token.neg;
    // Swallow the rest of the word after the caret, so accepting mid-word replaces it.
    let end = token.end;
    while (end < value.length && value[end] !== ' ' && value[end] !== ')') end++;
    const done = s.kind === 'value' || s.kind === 'var';
    const inserted = prefix + s.insert + (done && (end >= value.length || value[end] !== ' ') ? ' ' : '');
    const next = head + inserted + value.slice(end);
    const pos = head.length + inserted.length;
    onChange(next);
    setCaret(pos);
    // A finished term closes the list (it would cover whatever sits below the input); typing
    // or the arrow keys open it again. After a field or key the values follow, so it stays.
    if (done) setOpen(false);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(pos, pos);
    });
  };

  const onKeyDown = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (e.key === 'ArrowDown' && !open) {
      e.preventDefault();
      setOpen(true);
    } else if (e.key === 'ArrowDown' && suggestions.length) {
      e.preventDefault();
      setActive((a) => (a + 1) % suggestions.length);
    } else if (e.key === 'ArrowUp' && suggestions.length) {
      e.preventDefault();
      setActive((a) => (a <= 0 ? suggestions.length - 1 : a - 1));
    } else if ((e.key === 'Enter' || e.key === 'Tab') && open && active >= 0 && suggestions[active]) {
      e.preventDefault();
      accept(suggestions[active]);
    } else if (e.key === 'Tab' && open && suggestions.length === 1 && token.partial) {
      e.preventDefault();
      accept(suggestions[0]);
    } else if (e.key === 'Enter') {
      setOpen(false);
      onSubmit?.();
    } else if (e.key === 'Escape' && open && suggestions.length) {
      e.preventDefault();
      e.stopPropagation();
      setOpen(false);
    }
  };

  const syncCaret = () => setCaret(input.current?.selectionStart ?? value.length);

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
        aria-expanded={open && suggestions.length > 0}
        autoFocus={autoFocus}
        spellCheck={false}
        autoComplete="off"
        autoCapitalize="off"
        onChange={(e) => {
          onChange(e.target.value);
          setCaret(e.target.selectionStart ?? e.target.value.length);
          setOpen(true);
        }}
        onFocus={() => {
          setOpen(true);
          syncCaret();
        }}
        onBlur={() => setOpen(false)}
        onClick={syncCaret}
        onKeyUp={(e) => (e.key === 'ArrowLeft' || e.key === 'ArrowRight' || e.key === 'Home' || e.key === 'End') && syncCaret()}
        onKeyDown={onKeyDown}
      />
      {value && (
        <button type="button" className="filter__clear" aria-label="Clear filter" tabIndex={-1} onMouseDown={(e) => e.preventDefault()} onClick={() => onChange('')}>
          ×
        </button>
      )}
      {open && suggestions.length > 0 && (
        <ul className="filter__list" role="listbox">
          {suggestions.map((s, i) => (
            <li
              key={s.kind + s.text}
              role="option"
              aria-selected={i === active}
              className={`filter__opt${i === active ? ' is-active' : ''}`}
              onMouseDown={(e) => {
                e.preventDefault();
                accept(s);
              }}
              onMouseEnter={() => setActive(i)}
            >
              <span className={`filter__kind filter__kind--${s.kind}`}>{s.kind === 'field' ? 'field' : s.kind === 'key' ? 'key' : s.kind === 'var' ? 'var' : 'value'}</span>
              <span className="filter__text">{s.text}</span>
              {s.hint && <span className="filter__hint">{s.hint}</span>}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
