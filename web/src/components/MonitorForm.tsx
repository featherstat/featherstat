// Create / edit an uptime monitor in a modal. Validates locally, then shows the
// server's own error message inline when it refuses the request.
import { useState, type FormEvent } from 'react';
import { createMonitor, updateMonitor } from '../api/client';
import type { Monitor, MonitorInput, MonitorNotify } from '../api/types';
import { RENOTIFY, spell, withCurrent } from '../lib/alerts';
import { errorMessage } from '../lib/hooks';
import { useScope } from '../store/scope';
import { ChannelPicker } from './AlertBits';
import { Field, Modal, Toggle } from './Overlay';
import { ScopeFields } from './ProjectBits';
import { ErrorStrip } from './States';

const INTERVALS = [10, 30, 60, 120, 300, 600, 1800, 3600];
const intervalLabel = (s: number) => (s < 60 ? `${s} seconds` : s < 3600 ? `${s / 60} ${s === 60 ? 'minute' : 'minutes'}` : `${s / 3600} ${s === 3600 ? 'hour' : 'hours'}`);

/** Only the fields the API accepts — a Monitor also carries status fields. */
export const monitorInput = (m: MonitorInput): MonitorInput => ({
  name: m.name,
  url: m.url,
  interval_s: m.interval_s,
  timeout_ms: m.timeout_ms,
  expect_status: m.expect_status,
  enabled: m.enabled,
  notify: m.notify ?? null,
  project: m.project ?? null,
});

const BLANK: MonitorInput = { name: '', url: '', interval_s: 30, timeout_ms: 5000, expect_status: 200, enabled: true, notify: null };
const NOTIFY: MonitorNotify = { channels: [], after_failures: 2, renotify_min: 0 };
const FAILURES = [1, 2, 3, 5, 10];

type Errors = Partial<Record<Exclude<keyof MonitorInput, 'notify'>, string>>;

function validate(d: MonitorInput): Errors {
  const e: Errors = {};
  if (!d.name.trim()) e.name = 'Give the monitor a name.';
  else if (d.name.trim().length > 80) e.name = 'Keep the name under 80 characters.';
  const url = d.url.trim();
  if (!url) e.url = 'Enter the URL to probe.';
  else {
    try {
      const u = new URL(url);
      if (u.protocol !== 'http:' && u.protocol !== 'https:') e.url = 'The URL must start with http:// or https://.';
    } catch {
      e.url = 'That is not a valid URL, include the scheme, e.g. https://example.com/health.';
    }
  }
  // The server clamps out-of-range numbers silently (5–3600 s, 200–60000 ms, 100–599); refuse them here instead.
  if (!Number.isInteger(d.interval_s) || d.interval_s < 5 || d.interval_s > 3600) e.interval_s = 'Between 5 seconds and 1 hour.';
  if (!Number.isInteger(d.timeout_ms) || d.timeout_ms < 200 || d.timeout_ms > 60_000) e.timeout_ms = 'Between 200 and 60,000 ms.';
  else if (!e.interval_s && d.timeout_ms >= d.interval_s * 1000) e.timeout_ms = 'The timeout must be shorter than the interval.';
  if (!Number.isInteger(d.expect_status) || d.expect_status < 100 || d.expect_status > 599) e.expect_status = 'An HTTP status between 100 and 599.';
  return e;
}

export interface MonitorFormProps {
  /** The monitor being edited; omit to create one. */
  monitor?: Monitor | null;
  /** Prefill for a new monitor. */
  initial?: Partial<MonitorInput>;
  /** Names already taken (history is keyed by name, so duplicates would merge). */
  takenNames?: string[];
  onClose: () => void;
  onSaved: (m: Monitor) => void;
}

export function MonitorForm({ monitor, initial, takenNames = [], onClose, onSaved }: MonitorFormProps) {
  const [draft, setDraft] = useState<MonitorInput>(() => {
    if (monitor) return monitorInput(monitor);
    // a new monitor starts in the project chosen in the top bar
    const sc = useScope.getState();
    return { ...BLANK, project: sc.projects.find((p) => p.slug === sc.project)?.id ?? null, ...initial };
  });
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);
  const set = (patch: Partial<MonitorInput>) => {
    setDraft((d) => ({ ...d, ...patch }));
    setServerError(null);
  };

  const errors = validate(draft);
  const name = draft.name.trim();
  if (!errors.name && takenNames.some((n) => n.toLowerCase() === name.toLowerCase())) errors.name = 'Another monitor already has this name.';
  const show = (k: keyof Errors) => (touched ? errors[k] : undefined);
  const notify = draft.notify ?? null;
  const setNotify = (patch: Partial<MonitorNotify>) => set({ notify: { ...(notify ?? NOTIFY), ...patch } });
  const invalid = Object.keys(errors).length > 0;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (invalid || busy) return;
    setBusy(true);
    setServerError(null);
    const body: MonitorInput = { ...draft, name, url: draft.url.trim() };
    try {
      onSaved(monitor ? await updateMonitor(monitor.id, body) : await createMonitor(body));
    } catch (err) {
      setServerError(errorMessage(err));
      setBusy(false);
    }
  };

  const num = (v: string) => (v.trim() === '' ? NaN : Number(v));

  return (
    <Modal
      size="md"
      title={monitor ? `Edit ${monitor.name}` : 'New monitor'}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" form="monitor-form" className="btn btn--primary" disabled={busy || (touched && invalid)}>
            {busy ? 'Saving…' : monitor ? 'Save changes' : 'Create monitor'}
          </button>
        </>
      }
    >
      <form id="monitor-form" className="stack mf" onSubmit={(e) => void submit(e)} noValidate>
        <Field label="Name" hint={show('name') ? undefined : 'Shown in the list; probe history in the checks dataset is keyed by it.'}>
          <input className={`input${show('name') ? ' mf__bad' : ''}`} autoFocus value={draft.name} placeholder="Website" aria-invalid={!!show('name')} onChange={(e) => set({ name: e.target.value })} />
          {show('name') && <span className="mf__error" role="alert">{show('name')}</span>}
        </Field>
        <ScopeFields
          project={draft.project ?? null}
          withSource={false}
          onChange={(project) => set({ project })}
          allLabel="No project"
          hint="Its checks are filed under this project, and its “is down” alert belongs to it."
        />
        <Field label="URL" hint={show('url') ? undefined : 'Probed with GET from the Featherstat server.'}>
          <input
            className={`input input--mono${show('url') ? ' mf__bad' : ''}`}
            type="url"
            inputMode="url"
            spellCheck={false}
            autoCapitalize="off"
            value={draft.url}
            placeholder="https://api.example.com/health"
            aria-invalid={!!show('url')}
            onChange={(e) => set({ url: e.target.value })}
          />
          {show('url') && <span className="mf__error" role="alert">{show('url')}</span>}
        </Field>
        <div className="formrow mf__row">
          <Field label="Check every">
            <select className={`select${show('interval_s') ? ' mf__bad' : ''}`} value={draft.interval_s} onChange={(e) => set({ interval_s: Number(e.target.value) })}>
              {[...new Set([...INTERVALS, draft.interval_s])].filter((n) => Number.isFinite(n)).sort((a, b) => a - b).map((s) => <option key={s} value={s}>{intervalLabel(s)}</option>)}
            </select>
            {show('interval_s') && <span className="mf__error" role="alert">{show('interval_s')}</span>}
          </Field>
          <Field label="Timeout (ms)">
            <input
              className={`input input--mono mf__num${show('timeout_ms') ? ' mf__bad' : ''}`}
              type="number"
              min={200}
              max={60000}
              step={100}
              value={Number.isNaN(draft.timeout_ms) ? '' : draft.timeout_ms}
              aria-invalid={!!show('timeout_ms')}
              onChange={(e) => set({ timeout_ms: num(e.target.value) })}
            />
            {show('timeout_ms') && <span className="mf__error" role="alert">{show('timeout_ms')}</span>}
          </Field>
          <Field label="Expected status">
            <input
              className={`input input--mono mf__num${show('expect_status') ? ' mf__bad' : ''}`}
              type="number"
              min={100}
              max={599}
              step={1}
              value={Number.isNaN(draft.expect_status) ? '' : draft.expect_status}
              aria-invalid={!!show('expect_status')}
              onChange={(e) => set({ expect_status: num(e.target.value) })}
            />
            {show('expect_status') && <span className="mf__error" role="alert">{show('expect_status')}</span>}
          </Field>
        </div>
        <div className="mf__notify">
          <Toggle checked={!!notify} onChange={(on) => set({ notify: on ? { ...NOTIFY } : null })} label="Notify when this monitor is down" />
          {notify && (
            <>
              <div className="mf__notify-row">
                <span>After</span>
                <select className="select" aria-label="Failed checks before notifying" value={notify.after_failures} onChange={(e) => setNotify({ after_failures: Number(e.target.value) })}>
                  {withCurrent(FAILURES, notify.after_failures).map((n) => <option key={n} value={n}>{n} failed {n === 1 ? 'check' : 'checks'}</option>)}
                </select>
                <span>in a row{Number.isFinite(draft.interval_s) ? ` (about ${spell(draft.interval_s * notify.after_failures)})` : ''}</span>
              </div>
              <div className="mf__notify-row">
                <span>Remind while it stays down</span>
                <select className="select" aria-label="Remind while down" value={notify.renotify_min} onChange={(e) => setNotify({ renotify_min: Number(e.target.value) })}>
                  {withCurrent(RENOTIFY, notify.renotify_min).map((m) => <option key={m} value={m}>{m === 0 ? 'never' : `every ${spell(m * 60)}`}</option>)}
                </select>
              </div>
              <ChannelPicker value={notify.channels} onChange={(channels) => setNotify({ channels })} />
              <span className="field__hint">A message goes out when it goes down and again when it is back up. It also appears on the Alerts page.</span>
            </>
          )}
        </div>
        <Toggle checked={draft.enabled} onChange={(enabled) => set({ enabled })} label={draft.enabled ? 'Enabled: probing starts right away' : 'Disabled: kept, but not probed'} />
        {serverError && <ErrorStrip message={serverError} />}
      </form>
    </Modal>
  );
}
