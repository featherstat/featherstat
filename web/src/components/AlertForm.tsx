// Create / edit an alert rule: the visual query builder, the condition, who to tell,
// and a preview of what the rule would have done over a past range.
import { useMemo, useState, type FormEvent } from 'react';
import { createAlert, updateAlert } from '../api/client';
import type { AlertNoData, AlertOp, AlertRule, AlertRuleInput, AlertSeverity } from '../api/types';
import {
  BLANK_RULE, describeRule, FORS, fromBuilderQuery, INTERVALS, opHasWarning, OPS, RENOTIFY, ruleInput, spell, toBuilderQuery, WINDOWS, withCurrent,
} from '../lib/alerts';
import { errorMessage, useSchema } from '../lib/hooks';
import { useScope } from '../store/scope';
import { parseRange, useTime } from '../store/time';
import { AlertPreviewChart, ChannelPicker } from './AlertBits';
import { Field, Modal, Segmented, Toggle } from './Overlay';
import { ScopeFields } from './ProjectBits';
import { QueryBuilder } from './QueryBuilder';
import { ErrorState, ErrorStrip, Loading } from './States';

const RANGES = ['1h', '6h', '24h', '7d'] as const;
type Range = (typeof RANGES)[number];
const RANGE_MS: Record<Range, number> = { '1h': 3_600_000, '6h': 21_600_000, '24h': 86_400_000, '7d': 604_800_000 };

const NO_DATA: { value: AlertNoData; label: string }[] = [
  { value: 'ok', label: 'treat it as fine' },
  { value: 'alert', label: 'treat it as a breach' },
  { value: 'keep', label: 'keep the current state' },
];

const SEVERITIES: { value: AlertSeverity; label: string }[] = [
  { value: 'critical', label: 'Critical' },
  { value: 'warning', label: 'Warning' },
  { value: 'info', label: 'Info' },
];

const num = (v: string): number => (v.trim() === '' ? NaN : Number(v));

export interface AlertFormProps {
  /** The rule being edited; omit to create one. */
  rule?: AlertRule | null;
  /** Prefill for a new rule (a starter template). */
  initial?: AlertRuleInput;
  onClose: () => void;
  onSaved: (r: AlertRule) => void;
}

export function AlertForm({ rule, initial, onClose, onSaved }: AlertFormProps) {
  const { schema, error: schemaError, reload: reloadSchema } = useSchema();
  const [draft, setDraft] = useState<AlertRuleInput>(() => {
    if (rule) return ruleInput(rule);
    // a new rule starts on the project (and source) chosen in the top bar
    const sc = useScope.getState();
    const p = sc.projects.find((x) => x.slug === sc.project);
    const src = p?.sources.find((x) => x.slug === sc.source);
    return { ...structuredClone(initial ?? BLANK_RULE), project: initial?.project ?? p?.id ?? null, source: initial?.source ?? src?.id ?? null };
  });
  // Text of the two number fields, so "-" or "" can be typed without the value jumping.
  const [threshold, setThreshold] = useState(() => String(draft.condition.threshold));
  const [warning, setWarning] = useState(() => (draft.condition.warning === null || draft.condition.warning === undefined ? '' : String(draft.condition.warning)));
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);
  const globalRange = useTime((s) => s.range);
  const [range, setRange] = useState<Range>(() => (RANGES as readonly string[]).includes(globalRange ?? '') ? (globalRange as Range) : '24h');
  // The preview's "now" moves only when the range is changed, so typing does not shift the chart.
  const [anchor, setAnchor] = useState(() => Date.now());

  const set = (patch: Partial<AlertRuleInput>) => {
    setDraft((d) => ({ ...d, ...patch }));
    setServerError(null);
  };

  const t = num(threshold);
  const w = num(warning);
  const hasWarning = warning.trim() !== '' && opHasWarning(draft.condition.op);
  const errors: Record<string, string> = {};
  if (!draft.name.trim()) errors.name = 'Give the alert a name.';
  if (!Number.isFinite(t)) errors.threshold = 'Enter a number.';
  if (hasWarning) {
    if (!Number.isFinite(w)) errors.warning = 'Enter a number, or leave it empty.';
    else if (Number.isFinite(t)) {
      const up = draft.condition.op.startsWith('above');
      if (up ? w >= t : w <= t) errors.warning = up ? 'Must be lower than the alert threshold.' : 'Must be higher than the alert threshold.';
    }
  }
  const invalid = Object.keys(errors).length > 0;
  const show = (k: string) => (touched ? errors[k] : undefined);

  // The rule as it would be saved (and as the preview evaluates it).
  const body = useMemo<AlertRuleInput>(
    () => ({
      ...draft,
      name: draft.name.trim(),
      condition: { op: draft.condition.op, threshold: Number.isFinite(t) ? t : 0, warning: hasWarning && Number.isFinite(w) && !errors.warning ? w : null },
    }),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [draft, t, w, hasWarning, errors.warning],
  );

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (invalid || busy) return;
    setBusy(true);
    setServerError(null);
    try {
      onSaved(rule ? await updateAlert(rule.id, body) : await createAlert(body));
    } catch (err) {
      setServerError(errorMessage(err));
      setBusy(false);
    }
  };

  const pickRange = (r: Range) => {
    setRange(r);
    setAnchor(Date.now());
  };
  const windowTooLong = (parseRange(range) ?? RANGE_MS[range]) < draft.window_s * 1000 * 2;
  const select = (value: number, options: number[], onChange: (n: number) => void, label: (n: number) => string, aria: string) => (
    <select className="select" value={value} aria-label={aria} onChange={(e) => onChange(Number(e.target.value))}>
      {withCurrent(options, value).map((s) => <option key={s} value={s}>{label(s)}</option>)}
    </select>
  );

  return (
    <Modal
      size="full"
      className="al-editor"
      title={rule ? `Edit ${rule.name}` : 'New alert'}
      onClose={onClose}
      footer={
        <>
          <span className="al-editor__sentence" title="What this rule does">{describeRule(body)}</span>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" form="alert-form" className="btn btn--primary" disabled={busy || (touched && invalid)}>
            {busy ? 'Saving…' : rule ? 'Save changes' : 'Create alert'}
          </button>
        </>
      }
    >
      <div className="al-editor__grid">
        <section className="al-editor__preview" aria-label="Preview">
          <header className="al-editor__bar">
            <span className="al-editor__h">Preview</span>
            <span className="al-editor__hint">The value this rule watches, its threshold, and when it would have fired</span>
            <span className="ana-head-spacer" />
            <Segmented size="sm" ariaLabel="Preview range" value={range} onChange={pickRange} options={RANGES.map((r) => ({ value: r, label: r === '1h' ? 'Past hour' : r === '6h' ? '6 hours' : r === '24h' ? '24 hours' : '7 days' }))} />
          </header>
          <div className="al-editor__stage">
            <AlertPreviewChart
              rule={body}
              from={anchor - RANGE_MS[range]}
              to={anchor}
              skip={!Number.isFinite(t) ? 'Enter a threshold to see the preview.' : windowTooLong ? 'Pick a longer preview range than the evaluation window.' : null}
            />
          </div>
        </section>

        <form id="alert-form" className="al-editor__config" onSubmit={(e) => void submit(e)} noValidate>
          {serverError && <ErrorStrip message={serverError} />}

          <section className="al-sec">
            <h3 className="al-sec__h"><b>1</b> What to watch</h3>
            <ScopeFields
              project={draft.project ?? null}
              source={draft.source ?? null}
              onChange={(project, source) => set({ project, source })}
              projectLabel="In project"
              hint="The rule only counts rows of this project."
            />
            {schema ? (
              <QueryBuilder schema={schema} value={toBuilderQuery(draft.query)} onChange={(q) => set({ query: fromBuilderQuery(q) })} features={{ groupBy: true, limit: false, compare: false }} />
            ) : schemaError ? (
              <ErrorState compact message={schemaError} onRetry={reloadSchema} />
            ) : (
              <Loading />
            )}
            <p className="al-sec__note">
              The rule compares one number. With a formula, that is the formula; otherwise the first series.
              {draft.query.group_by?.length ? ` Each ${draft.query.group_by.join(' / ')} is watched and alerts on its own.` : ' Add a group-by to watch each service, host or monitor separately.'}
            </p>
          </section>

          <section className="al-sec">
            <h3 className="al-sec__h"><b>2</b> When to alert</h3>
            <div className="al-cond">
              <span className="al-cond__word">Alert when the value</span>
              <select className="select" aria-label="Comparison" value={draft.condition.op} onChange={(e) => set({ condition: { ...draft.condition, op: e.target.value as AlertOp } })}>
                {OPS.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
              </select>
              <span className="al-cond__field">
                <input className={`input input--mono al-cond__num${show('threshold') ? ' mf__bad' : ''}`} inputMode="decimal" aria-label="Alert threshold" aria-invalid={!!show('threshold')} value={threshold} placeholder="0" onChange={(e) => { setThreshold(e.target.value); setServerError(null); }} />
                {show('threshold') && <span className="mf__error" role="alert">{show('threshold')}</span>}
              </span>
              <span className="al-cond__word">over the last</span>
              {select(draft.window_s, WINDOWS, (window_s) => set({ window_s }), spell, 'Evaluation window')}
            </div>
            <div className="al-cond">
              <span className="al-cond__word">Check every</span>
              {select(draft.interval_s, INTERVALS, (interval_s) => set({ interval_s }), spell, 'Evaluation interval')}
              <span className="al-cond__word">and fire</span>
              {select(draft.for_s, FORS, (for_s) => set({ for_s }), (s) => (s === 0 ? 'right away' : `after ${spell(s)} of that`), 'For duration')}
            </div>
            {opHasWarning(draft.condition.op) && (
              <div className="al-cond">
                <span className="al-cond__word">Warn earlier, when it {OPS.find((o) => o.value === draft.condition.op)?.label}</span>
                <span className="al-cond__field">
                  <input className={`input input--mono al-cond__num${errors.warning ? ' mf__bad' : ''}`} inputMode="decimal" aria-label="Warning threshold" aria-invalid={!!errors.warning} value={warning} placeholder="optional" onChange={(e) => { setWarning(e.target.value); setServerError(null); }} />
                  {errors.warning && <span className="mf__error" role="alert">{errors.warning}</span>}
                </span>
              </div>
            )}
            <div className="al-cond">
              <span className="al-cond__word">If the query returns no data,</span>
              <select className="select" aria-label="No data behaviour" value={draft.no_data} onChange={(e) => set({ no_data: e.target.value as AlertNoData })}>
                {NO_DATA.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}
              </select>
            </div>
          </section>

          <section className="al-sec">
            <h3 className="al-sec__h"><b>3</b> Who to tell</h3>
            <div className="formrow al-who">
              <Field label="Name" grow>
                <input className={`input${show('name') ? ' mf__bad' : ''}`} value={draft.name} placeholder="Error rate above 5%" aria-invalid={!!show('name')} onChange={(e) => set({ name: e.target.value })} />
                {show('name') && <span className="mf__error" role="alert">{show('name')}</span>}
              </Field>
              <div className="field">
                <span className="field__label">Severity</span>
                <Segmented ariaLabel="Severity" value={draft.severity} onChange={(severity) => set({ severity })} options={SEVERITIES} />
              </div>
              <Field label="Remind while firing">
                {select(draft.renotify_min, RENOTIFY, (renotify_min) => set({ renotify_min }), (m) => (m === 0 ? 'never (notify once)' : `every ${spell(m * 60)}`), 'Remind while firing')}
              </Field>
            </div>
            <div className="field">
              <span className="field__label">Send to</span>
              <ChannelPicker value={draft.channels} onChange={(channels) => set({ channels })} />
              <span className="field__hint">A notification goes out when the alert starts firing and again when it is resolved.</span>
            </div>
            <Field label="Message (optional)" hint="Use {{value}}, {{threshold}}, {{window}}, {{name}}, {{group}} or {{group.field}}. Left empty, a sentence with the value and the threshold is written for you.">
              <textarea className="input al-msg" rows={2} value={draft.message} placeholder="{{group.service}} is failing {{value}}% of its requests." onChange={(e) => set({ message: e.target.value })} />
            </Field>
            <Toggle checked={draft.enabled} onChange={(enabled) => set({ enabled })} label={draft.enabled ? 'Enabled: evaluated on schedule' : 'Paused: kept, but not evaluated'} />
          </section>
        </form>
      </div>
    </Modal>
  );
}
