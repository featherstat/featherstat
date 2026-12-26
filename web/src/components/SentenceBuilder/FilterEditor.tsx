// The panel behind a filter chip: pick a field, an operator in words, then values with
// autocomplete from GET /api/values. Several values can be ticked for "is" / "is not".
import { useEffect, useMemo, useRef, useState } from 'react';
import { getValues } from '../../api/client';
import { NUMBER_OPS, OP_WORDS, opIsMulti, opTakesValue, STRING_OPS, type Clause, type FilterOp } from '../../lib/filterLang';
import { formatShort } from '../../lib/format';
import { fuzzyScore } from '../../lib/fuzzy';
import { valueLabel, type FieldChoice } from '../../lib/measures';
import { useTime } from '../../store/time';
import { Picker, type PickOption } from './parts';

export interface FilterEditorProps {
  fields: FieldChoice[];
  /** The clause being edited; absent when adding. */
  initial?: Clause;
  /** Text typed on the token that opened the panel. */
  query?: string;
  /** Name of the dataset's free-text field, offered as "text contains". */
  textLabel?: string | null;
  variables?: string[];
  onDone: (c: Clause) => void;
  onLeave: (tab?: 1 | -1) => void;
}

interface Val {
  value: string;
  count?: number;
}

const TEXT_FIELD = '\u0000text';

export function FilterEditor({ fields, initial, query = '', textLabel, variables, onDone, onLeave }: FilterEditorProps) {
  const [field, setField] = useState<string | null>(initial ? (initial.op === 'text' ? TEXT_FIELD : initial.field) : null);
  const [op, setOp] = useState<FilterOp>(initial?.op ?? 'is');
  const [picked, setPicked] = useState<string[]>(initial && opIsMulti(initial.op) ? initial.values : []);
  const [text, setText] = useState(initial && !opIsMulti(initial.op) ? (initial.values[0] ?? '') : '');
  const [remote, setRemote] = useState<Val[]>([]);
  const [active, setActive] = useState(-1);
  const input = useRef<HTMLInputElement>(null);
  const opRef = useRef<HTMLSelectElement>(null);

  const choice = fields.find((f) => f.name === field);
  const isText = field === TEXT_FIELD;
  const numeric = choice?.type === 'number';
  const ops = isText ? (['text'] as FilterOp[]) : numeric ? NUMBER_OPS : STRING_OPS;
  const multi = opIsMulti(op);
  const wantsValues = !!choice && !isText && multi;
  // Country codes are searched by name too, so the whole (short) list is fetched once.
  const local = choice?.name === 'country';

  useEffect(() => {
    if (!wantsValues || !choice) return;
    const ac = new AbortController();
    const t = setTimeout(() => {
      const { from, to } = useTime.getState();
      getValues({ dataset: choice.dataset, field: choice.name, q: local ? undefined : text.trim() || undefined, from, to, limit: local ? 300 : 30 }, ac.signal).then(
        (r) => !ac.signal.aborted && setRemote((r.values ?? []).filter((v) => v.value !== null && v.value !== '').map((v) => ({ value: String(v.value), count: v.count }))),
        () => undefined,
      );
    }, 120);
    return () => {
      clearTimeout(t);
      ac.abort();
    };
  }, [wantsValues, choice, local, local ? '' : text]); // eslint-disable-line react-hooks/exhaustive-deps

  const values = useMemo<Val[]>(() => {
    if (!wantsValues || !choice) return [];
    const q = text.trim();
    let list = remote;
    if (local && q) {
      list = remote
        .map((v) => ({ v, s: Math.max(fuzzyScore(q, valueLabel(choice.name, v.value)), fuzzyScore(q, v.value)) }))
        .filter((x) => x.s > 0)
        .sort((a, b) => b.s - a.s)
        .map((x) => x.v);
    }
    const out = list.slice(0, 30);
    for (const v of variables ?? []) if (!q || `$${v}`.includes(q)) out.push({ value: `$${v}` });
    if (q && !out.some((v) => v.value === q)) out.push({ value: q });
    return out;
  }, [wantsValues, choice, remote, text, local, variables]);

  useEffect(() => setActive(text.trim() && values.length ? 0 : -1), [text, values.length]);
  useEffect(() => {
    if (field !== null) (opTakesValue(op) ? input.current : opRef.current)?.focus();
  }, [field]); // eslint-disable-line react-hooks/exhaustive-deps

  const fieldOptions = useMemo<PickOption[]>(() => {
    const out: PickOption[] = fields.map((f) => ({ id: f.name, label: f.label, hint: f.json ? 'property' : f.type === 'number' ? 'number' : undefined, keywords: [f.name] }));
    if (textLabel) out.push({ id: TEXT_FIELD, label: `${textLabel} text`, hint: 'contains a word', keywords: ['text', 'search', 'contains'] });
    return out;
  }, [fields, textLabel]);

  if (field === null || (!choice && !isText)) {
    return (
      <Picker
        options={fieldOptions}
        initialQuery={query}
        placeholder="Filter by which field?"
        label="Field to filter by"
        onLeave={onLeave}
        onPick={(o) => {
          setField(o.id);
          setOp(o.id === TEXT_FIELD ? 'text' : 'is');
          setPicked([]);
          setText('');
        }}
      />
    );
  }

  const toggle = (v: string) => {
    setPicked((p) => (p.includes(v) ? p.filter((x) => x !== v) : [...p, v]));
    setText('');
    setActive(-1);
    input.current?.focus();
  };
  const name = isText ? '' : choice!.name;
  const ready = !opTakesValue(op) || (multi ? picked.length > 0 || !!text.trim() : !!text.trim());
  const done = () => {
    if (!ready) return;
    if (!opTakesValue(op)) onDone({ field: name, op, values: [] });
    else if (multi) onDone({ field: name, op, values: picked.length ? picked : [text.trim()] });
    else onDone({ field: name, op, values: [text.trim()] });
  };
  const changeOp = (next: FilterOp) => {
    if (opIsMulti(next) && !multi && text.trim()) {
      setPicked([text.trim()]);
      setText('');
    } else if (!opIsMulti(next) && multi && picked.length) {
      setText(picked[0]);
      setPicked([]);
    }
    setOp(next);
    requestAnimationFrame(() => (opTakesValue(next) ? input.current : opRef.current)?.focus());
  };
  const fieldWord = isText ? `${textLabel ?? 'text'} text` : choice!.label;

  return (
    <div
      className="sb-filter"
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          e.stopPropagation();
          onLeave();
        } else if (e.key === 'Enter' && (e.metaKey || e.ctrlKey || (e.target === opRef.current && !opTakesValue(op)))) {
          e.preventDefault();
          done();
        }
      }}
    >
      <div className="sb-filter__head">
        <button type="button" className="sb-filter__field" onClick={() => setField(null)} aria-label={`Field: ${fieldWord}. Change`} title="Change the field">
          {fieldWord}
        </button>
        <select ref={opRef} className="select sb-filter__op" value={op} aria-label="Condition" onChange={(e) => changeOp(e.target.value as FilterOp)} disabled={ops.length < 2}>
          {ops.map((o) => <option key={o} value={o}>{OP_WORDS[o]}</option>)}
          {!ops.includes(op) && <option value={op}>{OP_WORDS[op]}</option>}
        </select>
      </div>

      {opTakesValue(op) && (
        <>
          {multi && picked.length > 0 && (
            <div className="sb-filter__picked" aria-label="Chosen values">
              {picked.map((v) => (
                <span className="chip" key={v}>
                  {valueLabel(name, v)}
                  <button type="button" aria-label={`Remove ${valueLabel(name, v)}`} onClick={() => toggle(v)}>×</button>
                </span>
              ))}
            </div>
          )}
          <input
            ref={input}
            className="input sb-pick__input"
            value={text}
            type={numeric && !multi ? 'number' : 'text'}
            placeholder={multi ? (picked.length ? 'Add another value' : 'Search or type a value') : numeric ? 'A number' : 'Type the text'}
            aria-label={`Value for ${fieldWord}`}
            spellCheck={false}
            autoComplete="off"
            onChange={(e) => setText(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown' && values.length) {
                e.preventDefault();
                setActive((a) => Math.min(values.length - 1, a + 1));
              } else if (e.key === 'ArrowUp' && values.length) {
                e.preventDefault();
                setActive((a) => Math.max(-1, a - 1));
              } else if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) {
                e.preventDefault();
                // Enter ticks the highlighted value; Enter again, with nothing typed, applies.
                if (multi && active >= 0 && values[active]) toggle(values[active].value);
                else done();
              } else if (e.key === 'Backspace' && !text && multi && picked.length) {
                setPicked((p) => p.slice(0, -1));
              } else if (e.key === 'Tab') {
                // Tab leaves through the Apply button, in order.
              }
            }}
          />
          {wantsValues && (
            <ul className="sb-pick__list sb-filter__values" role="listbox" aria-multiselectable="true" aria-label={`Values of ${fieldWord}`}>
              {values.length === 0 && <li className="sb-pick__empty">Type a value and press Enter</li>}
              {values.map((v, i) => {
                const on = picked.includes(v.value);
                const label = valueLabel(name, v.value);
                return (
                  <li key={v.value} role="presentation">
                    <div
                      role="option"
                      aria-selected={on}
                      className={`sb-pick__opt${i === active ? ' is-active' : ''}${on ? ' is-selected' : ''}`}
                      onMouseEnter={() => setActive(i)}
                      onMouseDown={(e) => e.preventDefault()}
                      onClick={() => toggle(v.value)}
                    >
                      <span className="sb-filter__tick" aria-hidden="true">{on ? '✓' : ''}</span>
                      <span className="sb-pick__label">{label}{label !== v.value && <span className="sb-filter__raw"> {v.value}</span>}</span>
                      {v.count !== undefined && <span className="sb-pick__hint">{formatShort(v.count)}</span>}
                    </div>
                  </li>
                );
              })}
            </ul>
          )}
        </>
      )}

      <div className="sb-filter__foot">
        <span className="sb-filter__tip">{multi && opTakesValue(op) ? 'Enter ticks a value · Enter again applies' : 'Enter applies'}</span>
        <button type="button" className="btn btn--sm btn--primary" disabled={!ready} onClick={done}>
          {initial ? 'Apply' : 'Add filter'}
        </button>
      </div>
    </div>
  );
}
