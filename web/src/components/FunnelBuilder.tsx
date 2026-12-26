// The funnel definition form: ordered steps (label + filter, with an event-name
// shortcut), conversion window, actor, a global filter and one breakdown field.
import { useState } from 'react';
import type { Actor, FunnelSpec, FunnelStepDef, SchemaDataset } from '../api/types';
import { quoteValue } from '../lib/vars';
import { FilterInput } from './FilterInput';
import { Icon } from './Icon';
import { Segmented } from './Overlay';

export const MIN_STEPS = 2;
export const MAX_STEPS = 8;

const HOUR = 3_600_000;
const DAY = 86_400_000;

export const WINDOW_PRESETS: { ms: number; label: string }[] = [
  { ms: HOUR, label: '1h' },
  { ms: 6 * HOUR, label: '6h' },
  { ms: DAY, label: '24h' },
  { ms: 7 * DAY, label: '7d' },
  { ms: 30 * DAY, label: '30d' },
];

const UNITS: { ms: number; label: string }[] = [
  { ms: 60_000, label: 'minutes' },
  { ms: HOUR, label: 'hours' },
  { ms: DAY, label: 'days' },
];

/** `report_viewed` → `Report viewed` */
export const humanize = (name: string): string => {
  const s = name.replace(/[_-]+/g, ' ').trim();
  return s ? s[0].toUpperCase() + s.slice(1) : name;
};

/** The event name when a filter is exactly `name:<x>`, else ''. */
export function eventOf(filter: string): string {
  const m = /^name:(?:"([^"]+)"|([^\s()":]+))$/.exec(filter.trim());
  return m ? (m[1] ?? m[2]) : '';
}

/** Steps the server can run: only those with a filter. */
export const runnableSteps = (steps: FunnelStepDef[]): FunnelStepDef[] =>
  steps.filter((s) => s.filter.trim()).map((s, i) => ({ label: s.label.trim() || eventOf(s.filter) || `Step ${i + 1}`, filter: s.filter.trim() }));

function splitWindow(ms: number): { n: number; unit: number } {
  for (const u of [...UNITS].reverse()) if (ms >= u.ms && ms % u.ms === 0) return { n: ms / u.ms, unit: u.ms };
  return { n: Math.max(1, Math.round(ms / 60_000)), unit: 60_000 };
}

export interface FunnelBuilderProps {
  value: FunnelSpec;
  onChange: (next: FunnelSpec) => void;
  /** The `events` dataset from the schema (autocomplete + breakdown fields). */
  events: SchemaDataset | null;
  /** Known event names, most frequent first. */
  eventNames: string[];
}

export function FunnelBuilder({ value, onChange, events, eventNames }: FunnelBuilderProps) {
  const isPreset = WINDOW_PRESETS.some((w) => w.ms === value.window_ms);
  const [custom, setCustom] = useState(!isPreset);
  const set = (patch: Partial<FunnelSpec>) => onChange({ ...value, ...patch });
  const setStep = (i: number, patch: Partial<FunnelStepDef>) => set({ steps: value.steps.map((s, j) => (j === i ? { ...s, ...patch } : s)) });
  const move = (i: number, by: number) => {
    const j = i + by;
    if (j < 0 || j >= value.steps.length) return;
    const steps = [...value.steps];
    [steps[i], steps[j]] = [steps[j], steps[i]];
    set({ steps });
  };
  const dims = events?.fields.filter((f) => f.role === 'dimension' && f.type !== 'text').map((f) => f.name) ?? [];
  const win = splitWindow(value.window_ms);

  const pickEvent = (i: number, name: string) => {
    const s = value.steps[i];
    const prevAuto = humanize(eventOf(s.filter));
    const autoLabel = !s.label.trim() || /^Step \d+$/.test(s.label.trim()) || s.label === prevAuto;
    setStep(i, { filter: name ? `name:${quoteValue(name)}` : '', ...(autoLabel && name ? { label: humanize(name) } : {}) });
  };

  return (
    <div className="qb fb">
      <ol className="qb__series">
        {value.steps.map((s, i) => {
          const ev = eventOf(s.filter);
          return (
            <li className="qb__row" key={i}>
              <span className="qb__key">{i + 1}</span>
              <input
                className="input qb__label qb__label--wide"
                value={s.label}
                placeholder={`Step ${i + 1}`}
                aria-label={`Label of step ${i + 1}`}
                onChange={(e) => setStep(i, { label: e.target.value })}
              />
              <select
                className="select fb__event"
                value={ev && eventNames.includes(ev) ? ev : ''}
                aria-label={`Event of step ${i + 1}`}
                title="Pick an event name: writes name:<event> into the filter"
                onChange={(e) => pickEvent(i, e.target.value)}
              >
                <option value="">{s.filter.trim() && !ev ? 'Custom filter' : 'Event…'}</option>
                {eventNames.map((n) => <option key={n} value={n}>{n}</option>)}
              </select>
              <span className="qb__word">where</span>
              <FilterInput
                className="qb__filter"
                value={s.filter}
                onChange={(filter) => setStep(i, { filter })}
                dataset={events}
                placeholder="name:signup   or   name:pageview path:/pricing"
                ariaLabel={`Filter of step ${i + 1}`}
              />
              <span className="fb__move">
                <button type="button" className="iconbtn" disabled={i === 0} onClick={() => move(i, -1)} aria-label={`Move step ${i + 1} up`} title="Move up">
                  <Icon name="arrowUp" size={13} />
                </button>
                <button type="button" className="iconbtn" disabled={i === value.steps.length - 1} onClick={() => move(i, 1)} aria-label={`Move step ${i + 1} down`} title="Move down">
                  <Icon name="arrowDown" size={13} />
                </button>
                <button
                  type="button"
                  className="iconbtn"
                  disabled={value.steps.length <= MIN_STEPS}
                  onClick={() => set({ steps: value.steps.filter((_, j) => j !== i) })}
                  aria-label={`Remove step ${i + 1}`}
                  title="Remove step"
                >
                  <Icon name="x" size={14} />
                </button>
              </span>
            </li>
          );
        })}
        <li className="qb__add">
          <button
            type="button"
            className="btn btn--sm btn--ghost"
            disabled={value.steps.length >= MAX_STEPS}
            onClick={() => set({ steps: [...value.steps, { label: `Step ${value.steps.length + 1}`, filter: '' }] })}
          >
            <Icon name="plus" size={13} /> Step
          </button>
          <span className="qb__hint">
            {value.steps.length >= MAX_STEPS ? `A funnel has at most ${MAX_STEPS} steps.` : 'Steps must happen in this order, within the conversion window of the first.'}
          </span>
        </li>
      </ol>

      <div className="ana-opts">
        <div className="ana-opt">
          <span className="qb__optlabel">Conversion window</span>
          <div className="fb__window">
            <Segmented<string>
              size="sm"
              ariaLabel="Conversion window"
              value={custom || !isPreset ? 'custom' : String(value.window_ms)}
              options={[...WINDOW_PRESETS.map((w) => ({ value: String(w.ms), label: w.label })), { value: 'custom', label: 'Custom' }]}
              onChange={(v) => {
                if (v === 'custom') setCustom(true);
                else {
                  setCustom(false);
                  set({ window_ms: Number(v) });
                }
              }}
            />
            {(custom || !isPreset) && (
              <>
                <input
                  className="input ana-num"
                  type="number"
                  min={1}
                  step={1}
                  value={win.n}
                  aria-label="Custom window length"
                  onChange={(e) => {
                    const n = Math.floor(Number(e.target.value));
                    if (Number.isFinite(n) && n >= 1) set({ window_ms: n * win.unit });
                  }}
                />
                <select className="select" value={win.unit} aria-label="Custom window unit" onChange={(e) => set({ window_ms: win.n * Number(e.target.value) })}>
                  {UNITS.map((u) => <option key={u.ms} value={u.ms}>{u.label}</option>)}
                </select>
              </>
            )}
          </div>
        </div>
        <div className="ana-opt">
          <span className="qb__optlabel">Counted by</span>
          <Segmented<Actor>
            size="sm"
            ariaLabel="Counted by"
            value={value.actor}
            options={[
              { value: 'visitor', label: 'Visitor', title: 'Anonymous visitor id (rotates daily)' },
              { value: 'user', label: 'Signed-in user', title: 'Only events that carry a user_id' },
              { value: 'session', label: 'Session', title: 'All steps within one visit' },
            ]}
            onChange={(actor) => set({ actor })}
          />
        </div>
        <div className="ana-opt">
          <span className="qb__optlabel">Break down by</span>
          <select className="select" value={value.group_by ?? ''} aria-label="Break down by" onChange={(e) => set({ group_by: e.target.value || null })}>
            <option value="">Nothing</option>
            {dims.map((d) => <option key={d} value={d}>{d}</option>)}
            {value.group_by && !dims.includes(value.group_by) && <option value={value.group_by}>{value.group_by}</option>}
          </select>
        </div>
        <div className="ana-opt ana-opt--grow">
          <span className="qb__optlabel">Filter all steps</span>
          <FilterInput value={value.filter ?? ''} onChange={(filter) => set({ filter })} dataset={events} placeholder="applies to every step, e.g. device:mobile -country:US" ariaLabel="Filter all steps" />
        </div>
      </div>
    </div>
  );
}
