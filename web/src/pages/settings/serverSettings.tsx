// The server's own settings (GET / PUT /api/admin/settings), as the admin sections use them:
// one hook that loads them and holds unsaved changes, and the rows and bars that edit them.
// A value shows its default; "Reset to default" removes the saved value (PUT … null).
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { getSettings, putSettings } from '../../api/client';
import type { ServerSettings, SettingsPatch, SettingsResponse, SettingsSectionName } from '../../api/types';
import { Icon } from '../../components/Icon';
import { errorMessage } from '../../lib/hooks';

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

type Draft = Record<string, Record<string, unknown>>;

/** One section of the settings (`ingest`, `scrub`, …) with unsaved changes laid over it. */
export interface SettingsForm<S extends SettingsSectionName> {
  /** The value shown: the unsaved one if there is one, else what is in effect. */
  get: <K extends keyof ServerSettings[S]>(key: K) => ServerSettings[S][K];
  /** The built-in value, with this server's flags and environment applied. */
  def: <K extends keyof ServerSettings[S]>(key: K) => ServerSettings[S][K];
  set: <K extends keyof ServerSettings[S]>(key: K, value: ServerSettings[S][K]) => void;
  /** Back to the default (removes the saved value when saved). */
  reset: (key: keyof ServerSettings[S]) => void;
  /** Does the shown value differ from the default? */
  changed: (key: keyof ServerSettings[S]) => boolean;
  /** Has this key an unsaved change? */
  pending: (key: keyof ServerSettings[S]) => boolean;
}

export interface ServerSettingsState {
  data: SettingsResponse | null;
  error: string | null;
  reload: () => void;
  form: <S extends SettingsSectionName>(section: S) => SettingsForm<S>;
  /** The unsaved values of one section, merged over what is in effect. */
  merged: <S extends SettingsSectionName>(section: S) => ServerSettings[S];
  dirty: boolean;
  saving: boolean;
  saveError: string | null;
  /** Set for a moment after a successful save. */
  justSaved: boolean;
  save: () => Promise<boolean>;
  discard: () => void;
}

export function useServerSettings(): ServerSettingsState {
  const [data, setData] = useState<SettingsResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);
  const [draft, setDraft] = useState<Draft>({});
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [justSaved, setJustSaved] = useState(false);
  const timer = useRef<number | null>(null);

  useEffect(() => {
    const ac = new AbortController();
    getSettings(ac.signal).then(
      (r) => {
        setData(r);
        setError(null);
      },
      (e) => !ac.signal.aborted && setError(errorMessage(e)),
    );
    return () => ac.abort();
  }, [nonce]);
  useEffect(() => () => { if (timer.current) window.clearTimeout(timer.current); }, []);

  const dirty = Object.values(draft).some((s) => Object.keys(s).length > 0);

  const form = useCallback(
    <S extends SettingsSectionName>(section: S): SettingsForm<S> => {
      const eff = (data?.settings[section] ?? {}) as Record<string, unknown>;
      const defs = (data?.defaults[section] ?? {}) as Record<string, unknown>;
      const saved = (data?.saved[section] ?? {}) as Record<string, unknown>;
      const d = draft[section] ?? {};
      const shown = (k: string): unknown => (k in d ? (d[k] === null ? defs[k] : d[k]) : eff[k]);
      const put = (k: string, v: unknown | undefined) => {
        setSaveError(null);
        setDraft((old) => {
          const sec = { ...(old[section] ?? {}) };
          if (v === undefined) delete sec[k];
          else sec[k] = v;
          return { ...old, [section]: sec };
        });
      };
      return {
        get: (key) => shown(key as string) as never,
        def: (key) => defs[key as string] as never,
        set: (key, value) => {
          const k = key as string;
          // back to what is in effect = no change; equal to the default = drop the saved value
          if (same(value, defs[k])) put(k, k in saved ? null : same(value, eff[k]) ? undefined : value);
          else put(k, same(value, eff[k]) ? undefined : value);
        },
        reset: (key) => {
          const k = key as string;
          put(k, k in saved || !same(eff[k], defs[k]) ? null : undefined);
        },
        changed: (key) => !same(shown(key as string), defs[key as string]),
        pending: (key) => (key as string) in d,
      };
    },
    [data, draft],
  );

  const merged = useCallback(
    <S extends SettingsSectionName>(section: S): ServerSettings[S] => {
      const out = { ...(data?.settings[section] ?? {}) } as Record<string, unknown>;
      const defs = (data?.defaults[section] ?? {}) as Record<string, unknown>;
      for (const [k, v] of Object.entries(draft[section] ?? {})) out[k] = v === null ? defs[k] : v;
      return out as unknown as ServerSettings[S];
    },
    [data, draft],
  );

  const save = useCallback(async () => {
    setSaving(true);
    setSaveError(null);
    try {
      const patch: Draft = {};
      for (const [s, sec] of Object.entries(draft)) if (Object.keys(sec).length > 0) patch[s] = sec;
      const r = await putSettings(patch as SettingsPatch);
      setData(r);
      setDraft({});
      setJustSaved(true);
      if (timer.current) window.clearTimeout(timer.current);
      timer.current = window.setTimeout(() => setJustSaved(false), 2500);
      return true;
    } catch (e) {
      setSaveError(errorMessage(e));
      return false;
    } finally {
      setSaving(false);
    }
  }, [draft]);

  const discard = useCallback(() => {
    setDraft({});
    setSaveError(null);
  }, []);

  return useMemo(
    () => ({ data, error, reload: () => setNonce((n) => n + 1), form, merged, dirty, saving, saveError, justSaved, save, discard }),
    [data, error, form, merged, dirty, saving, saveError, justSaved, save, discard],
  );
}

/** Unsaved changes: say so, and offer to save or drop them. Stays in view while scrolling. */
export function SaveBar({ s, note }: { s: ServerSettingsState; note?: string }) {
  if (!s.dirty && !s.justSaved && !s.saveError) return null;
  return (
    <div className={`set-savebar${s.dirty ? ' is-dirty' : ''}`} role="status">
      {s.saveError ? (
        <span className="set-error" role="alert">Not saved: {s.saveError}</span>
      ) : s.dirty ? (
        <span className="set-savebar__text">You have unsaved changes.{note ? ` ${note}` : ''}</span>
      ) : (
        <span className="set-ok"><Icon name="check" size={14} /> Saved. In effect now, no restart needed.</span>
      )}
      {s.dirty && (
        <span className="set-savebar__actions">
          <button type="button" className="btn" disabled={s.saving} onClick={s.discard}>Discard</button>
          <button type="button" className="btn btn--primary" disabled={s.saving} onClick={() => void s.save()}>{s.saving ? 'Saving…' : 'Save changes'}</button>
        </span>
      )}
    </div>
  );
}

function DefaultLine({ text, changed, onReset }: { text: string; changed: boolean; onReset: () => void }) {
  return (
    <span className="set-row__default">
      Default: {text}
      {changed && <button type="button" className="set-linkbtn" onClick={onReset}>Reset to default</button>}
    </span>
  );
}

/** A titled setting: words on the left, the control on the right. */
export function SettingRow({ title, children, control, foot, pending }: { title: ReactNode; children?: ReactNode; control: ReactNode; foot?: ReactNode; pending?: boolean }) {
  return (
    <div className={`set-row${pending ? ' is-pending' : ''}`}>
      <div className="set-row__words">
        <div className="set-row__title">{title}</div>
        {children && <div className="set-row__desc">{children}</div>}
        {foot}
      </div>
      <div className="set-row__control">{control}</div>
    </div>
  );
}

type BoolKeys<T> = { [K in keyof T]: T[K] extends boolean ? K : never }[keyof T];
type NumKeys<T> = { [K in keyof T]: T[K] extends number ? K : never }[keyof T];

export function ToggleRow<S extends SettingsSectionName>({ form, k, title, children, disabled, extra }: {
  form: SettingsForm<S>;
  k: BoolKeys<ServerSettings[S]>;
  title: ReactNode;
  children?: ReactNode;
  disabled?: boolean;
  extra?: ReactNode;
}) {
  const on = form.get(k) as boolean;
  const def = form.def(k) as boolean;
  return (
    <SettingRow
      title={title}
      pending={form.pending(k)}
      foot={<>{extra}<DefaultLine text={def ? 'on' : 'off'} changed={form.changed(k)} onReset={() => form.reset(k)} /></>}
      control={
        <label className="toggle" title={on ? 'On' : 'Off'}>
          <input type="checkbox" checked={on} disabled={disabled} aria-label={typeof title === 'string' ? title : undefined} onChange={(e) => form.set(k, e.target.checked as never)} />
          <span className="toggle__track" aria-hidden="true" />
          <span className="toggle__label set-row__state">{on ? 'On' : 'Off'}</span>
        </label>
      }
    >
      {children}
    </SettingRow>
  );
}

/** A whole or decimal number that is saved as typed. */
export function NumberInput({ value, onChange, min = 0, max, integer, placeholder, label, width = 92 }: {
  value: number | null;
  /** null = the box is empty (only when `placeholder` says what that means). */
  onChange: (v: number | null) => void;
  min?: number;
  max?: number;
  integer?: boolean;
  placeholder?: string;
  label: string;
  width?: number;
}) {
  const [text, setText] = useState(value === null ? '' : String(value));
  const [bad, setBad] = useState(false);
  useEffect(() => {
    setText(value === null ? '' : String(value));
    setBad(false);
  }, [value]);
  const parse = (t: string): number | null | undefined => {
    if (t.trim() === '') return placeholder !== undefined ? null : undefined;
    const n = Number(t);
    if (!Number.isFinite(n) || n < min || (max !== undefined && n > max) || (integer && !Number.isInteger(n))) return undefined;
    return n;
  };
  return (
    <input
      className={`input set-num${bad ? ' is-bad' : ''}`}
      style={{ width }}
      inputMode={integer ? 'numeric' : 'decimal'}
      aria-label={label}
      aria-invalid={bad}
      placeholder={placeholder}
      value={text}
      onChange={(e) => {
        setText(e.target.value);
        const v = parse(e.target.value);
        setBad(v === undefined);
        if (v !== undefined) onChange(v);
      }}
      onBlur={() => {
        if (parse(text) === undefined) {
          setText(value === null ? '' : String(value));
          setBad(false);
        }
      }}
    />
  );
}

export function NumberRow<S extends SettingsSectionName>({ form, k, title, children, unit, integer, max, zero }: {
  form: SettingsForm<S>;
  k: NumKeys<ServerSettings[S]>;
  title: ReactNode;
  children?: ReactNode;
  unit?: string;
  integer?: boolean;
  max?: number;
  /** What 0 means, e.g. "no limit". */
  zero?: string;
}) {
  const v = form.get(k) as number;
  const def = form.def(k) as number;
  const say = (n: number) => (n === 0 && zero ? `0 (${zero})` : `${n.toLocaleString('en-US')}${unit ? ` ${unit}` : ''}`);
  return (
    <SettingRow
      title={title}
      pending={form.pending(k)}
      foot={<DefaultLine text={say(def)} changed={form.changed(k)} onReset={() => form.reset(k)} />}
      control={
        <span className="set-row__num">
          <NumberInput value={v} label={typeof title === 'string' ? title : String(k)} integer={integer} max={max} onChange={(n) => n !== null && form.set(k, n as never)} />
          {unit && <span className="set-row__unit">{v === 0 && zero ? zero : unit}</span>}
        </span>
      }
    >
      {children}
    </SettingRow>
  );
}

/** A list of short values (keys, hosts): type one and press Enter; × removes. */
export function ListEditor({ values, onChange, placeholder, label, normalize = (s) => s.trim(), validate }: {
  values: string[];
  onChange: (v: string[]) => void;
  placeholder: string;
  label: string;
  normalize?: (s: string) => string;
  /** A reason the value cannot be added, or null. */
  validate?: (s: string) => string | null;
}) {
  const [text, setText] = useState('');
  const [error, setError] = useState<string | null>(null);
  const add = () => {
    const parts = text.split(/[\s,]+/).map(normalize).filter(Boolean);
    if (parts.length === 0) return;
    for (const p of parts) {
      const why = validate?.(p) ?? null;
      if (why) {
        setError(why);
        return;
      }
    }
    onChange([...values, ...parts.filter((p, i) => !values.includes(p) && parts.indexOf(p) === i)]);
    setText('');
    setError(null);
  };
  return (
    <div className="set-listedit">
      <div className="chips">
        {values.map((v) => (
          <span className="chip" key={v}>
            {v}
            <button type="button" aria-label={`Remove ${v}`} onClick={() => onChange(values.filter((x) => x !== v))}>×</button>
          </span>
        ))}
        <input
          className="chips__input input--mono"
          aria-label={label}
          placeholder={placeholder}
          value={text}
          spellCheck={false}
          autoCapitalize="off"
          onChange={(e) => { setText(e.target.value); setError(null); }}
          onKeyDown={(e) => {
            if (e.key === 'Enter' || e.key === ',') {
              e.preventDefault();
              add();
            } else if (e.key === 'Backspace' && text === '' && values.length > 0) {
              onChange(values.slice(0, -1));
            }
          }}
          onBlur={add}
        />
      </div>
      {error && <span className="set-error" role="alert">{error}</span>}
    </div>
  );
}
