// Settings → Retention (admins): how long individual rows are kept, per kind of data, and
// what stays after they are gone.
import { useState } from 'react';
import { getRetentionStatus, runRetention } from '../../api/client';
import type { RetentionKey, RetentionRun } from '../../api/types';
import { Icon } from '../../components/Icon';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatBytes, formatDateTime } from '../../lib/format';
import { useAsync } from '../../lib/hooks';
import { Confirm, Notice } from './bits';
import { NumberInput, SaveBar, useServerSettings } from './serverSettings';

const DATASETS: { k: Exclude<RetentionKey, 'default_days'>; title: string; what: string }[] = [
  { k: 'events', title: 'Events', what: 'Page views and the events you track, with their properties and user ids' },
  { k: 'sessions', title: 'Sessions', what: 'One row per visit' },
  { k: 'requests', title: 'Requests', what: 'What your services handled' },
  { k: 'logs', title: 'Logs', what: 'Log lines with their messages and attributes' },
  { k: 'metrics', title: 'Metrics', what: 'Metric samples' },
  { k: 'spans', title: 'Traces', what: 'Every step of a traced request' },
  { k: 'checks', title: 'Uptime checks', what: 'Every probe of every monitor' },
];
const MAX_DAYS = 36500;
const SPAN_DAYS = 7;
const days = (d: number) => `${d.toLocaleString('en-US')} ${d === 1 ? 'day' : 'days'}`;

export default function RetentionSection() {
  const settings = useServerSettings();
  const status = useAsync((signal) => getRetentionStatus(signal), []);
  const [confirming, setConfirming] = useState(false);
  const [result, setResult] = useState<RetentionRun | null>(null);

  if (!settings.data || !status.data) {
    const err = settings.error ?? status.error;
    return <section className="panel set__state">{err ? <ErrorState message={err} onRetry={() => { settings.reload(); status.reload(); }} /> : <Loading label="Loading retention" />}</section>;
  }
  const form = settings.form('retention');
  const defs = settings.data.defaults.retention;
  const all = form.get('default_days');
  const rows = new Map(status.data.datasets.map((d) => [d.dataset, d]));
  const last = result ?? status.data.last_run;

  /** What an empty box means for a dataset, given everything else on screen. */
  const fallback = (k: RetentionKey): number | null => {
    if (k === 'sessions') {
      const ev = form.get('events');
      if (ev !== null) return ev === 0 ? null : ev;
    }
    // traces go after a week unless told otherwise, or sooner when all data does
    if (k === 'spans') return all && all > 0 ? Math.min(all, SPAN_DAYS) : SPAN_DAYS;
    return all && all > 0 ? all : null;
  };
  const effective = (k: Exclude<RetentionKey, 'default_days'>): number | null => {
    const v = form.get(k);
    if (v === 0) return null;
    return v ?? fallback(k);
  };
  const emptyWord = (k: RetentionKey): string => {
    if (k === 'default_days') return 'forever';
    const f = fallback(k);
    if (k === 'sessions' && form.get('events') !== null) return f === null ? 'forever, as events' : `${f}, as events`;
    if (k === 'spans' && f === SPAN_DAYS) return `${SPAN_DAYS}`;
    return f === null ? 'forever' : `${f}, as all data`;
  };
  const anyLimit = DATASETS.some((d) => effective(d.k) !== null);
  const save = async () => {
    const ok = await settings.save();
    if (ok) status.reload();
    return ok;
  };

  return (
    <div className="set-stack">
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Keep individual rows for</h3>
            <p className="set-text">
              A number of days, or empty to keep them forever. Rows expire by whole days, shortly after the server’s midnight. The database file is {formatBytes(status.data.db_bytes)} now.
            </p>
          </div>
        </div>
        <table className="list set-ret">
          <thead>
            <tr>
              <th>Data</th>
              <th className="is-right" style={{ width: 110 }}>Rows now</th>
              <th style={{ width: 150 }}>Oldest row</th>
              <th style={{ width: 230 }}>Keep for</th>
            </tr>
          </thead>
          <tbody>
            <tr className="set-ret__all">
              <td>
                <span className="list__title">All data</span>
                <span className="list__desc">Used for every kind of data that has no number of its own</span>
              </td>
              <td /><td />
              <td>
                <RetInput label="Days to keep all data" value={all} placeholder={emptyWord('default_days')} onChange={(v) => form.set('default_days', v)} />
                <ResetNote show={form.changed('default_days')} def={defs.default_days} onReset={() => form.reset('default_days')} />
              </td>
            </tr>
            {DATASETS.map((d) => {
              const r = rows.get(d.k);
              const v = form.get(d.k);
              const eff = effective(d.k);
              return (
                <tr key={d.k} className={form.pending(d.k) ? 'is-pending' : undefined}>
                  <td>
                    <span className="list__title">{d.title}</span>
                    <span className="list__desc">{d.what}</span>
                  </td>
                  <td className="is-num is-right">{r ? r.rows.toLocaleString('en-US') : '–'}</td>
                  <td className="is-dim" title={r?.oldest_ts ? formatDateTime(r.oldest_ts) : undefined}>{r?.oldest_ts && r.rows > 0 ? formatAgo(r.oldest_ts) : '–'}</td>
                  <td>
                    <RetInput label={`Days to keep ${d.title.toLowerCase()}`} value={v} placeholder={emptyWord(d.k)} onChange={(x) => form.set(d.k, x)} />
                    <span className="set-ret__eff">{v === 0 ? 'Kept forever, whatever “All data” says' : eff === null ? 'Kept forever' : `Deleted after ${days(eff)}`}</span>
                    <ResetNote show={form.changed(d.k)} def={defs[d.k]} onReset={() => form.reset(d.k)} />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
        <p className="set-dim set-cardfoot">To keep one kind of data forever while “All data” has a number, enter 0 for it. Sessions follow events unless they have a number of their own.</p>
      </section>
      <SaveBar s={{ ...settings, save }} note="Nothing is deleted until the next midnight, or until you press Run now." />

      <section className="panel set-card panel--pad">
        <h3 className="set-card__title">What is kept after rows expire</h3>
        <ul className="set-bullets">
          <li><b>Dashboard totals stay.</b> Counts, sums and percentiles per time bucket are stored separately and are not deleted, so charts keep their history. The totals hold no visitor, session or user ids, but they do hold values such as paths and property values.</li>
          <li><b>The detail goes.</b> Single events, log messages, properties and user ids older than the limit are deleted. Pages that read single rows, such as Events, Logs, Sessions, Funnels, Flows and SQL, then only reach back as far as the rows do.</li>
          <li><b>Deleted rows cannot be brought back</b> from the totals. A backup taken earlier still has them until it rotates out.</li>
          <li>The audit log has its own setting (<code>FEATHERSTAT_AUDIT_DAYS</code>); alert history is kept for 90 days; the erasure log is kept.</li>
        </ul>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Run now</h3>
            <p className="set-text">
              Deletes the rows that are past their limit now instead of at the next midnight.{' '}
              {last ? <>Last run <span title={formatDateTime(last.at)}>{formatAgo(last.at)}</span>.</> : 'It has not run since the server started.'}
            </p>
          </div>
          <button type="button" className="btn" disabled={settings.dirty || !anyLimit} title={settings.dirty ? 'Save your changes first' : !anyLimit ? 'Everything is kept forever: there is nothing to delete' : undefined} onClick={() => setConfirming(true)}>
            <Icon name="play" size={13} /> Run now
          </button>
        </div>
        {last && <RunResult run={last} fresh={result !== null} />}
        <div className="set-cardbody">
          <Notice>
            <b>The database file does not shrink by itself.</b> Deleting rows frees space inside the file, which new data then reuses. To make the file smaller, and to be sure deleted data is gone from it, stop the server and run <code>featherstat --db &lt;file&gt; compact</code>. It writes a new file without the freed space and keeps the old one next to it as <code>*.before-compact-&lt;time&gt;</code> for you to delete.
          </Notice>
        </div>
      </section>

      {confirming && (
        <Confirm
          title="Delete expired rows now?"
          action="Delete expired rows"
          run={async () => setResult(await runRetention())}
          onClose={() => setConfirming(false)}
          onDone={() => { setConfirming(false); status.reload(); }}
        >
          <p>Rows older than these limits are deleted for good:</p>
          <ul className="set-bullets">
            {DATASETS.filter((d) => effective(d.k) !== null).map((d) => <li key={d.k}>{d.title}: older than {days(effective(d.k) ?? 0)}</li>)}
          </ul>
          <p>Dashboard totals are kept. This cannot be undone; only a backup taken earlier still has the rows.</p>
        </Confirm>
      )}
    </div>
  );
}

function RetInput({ value, onChange, placeholder, label }: { value: number | null; onChange: (v: number | null) => void; placeholder: string; label: string }) {
  return (
    <span className="set-row__num">
      <NumberInput value={value} onChange={onChange} integer max={MAX_DAYS} placeholder={placeholder} label={label} width={130} />
      <span className="set-row__unit">days</span>
    </span>
  );
}

function ResetNote({ show, def, onReset }: { show: boolean; def: number | null; onReset: () => void }) {
  if (!show) return null;
  return (
    <span className="set-row__default">
      Default: {def === null ? 'keep forever' : `${def} days`}
      <button type="button" className="set-linkbtn" onClick={onReset}>Reset to default</button>
    </span>
  );
}

function RunResult({ run, fresh }: { run: RetentionRun; fresh: boolean }) {
  const list = Object.entries(run.datasets ?? {});
  const total = list.reduce((a, [, d]) => a + (d.deleted ?? 0), 0);
  return (
    <div className="set-cardbody set-runresult" data-testid="retention-result">
      <p className={fresh ? 'set-ok' : 'set-dim'}>
        {fresh && <Icon name="check" size={14} />}
        {fresh ? 'Done. ' : 'Last run: '}
        {total === 0 ? 'No rows were past their limit.' : `${total.toLocaleString('en-US')} rows deleted.`}
        {run.db_bytes_before !== undefined && run.db_bytes_after !== undefined && ` Database file: ${formatBytes(run.db_bytes_before)} before, ${formatBytes(run.db_bytes_after)} after.`}
      </p>
      {list.length > 0 && (
        <table className="list set-runresult__table">
          <thead><tr><th>Data</th><th>Limit</th><th>Deleted rows older than</th><th className="is-right">Rows deleted</th></tr></thead>
          <tbody>
            {list.map(([name, d]) => (
              <tr key={name}>
                <td>{DATASETS.find((x) => x.k === name)?.title ?? name}</td>
                <td>{d.days === null ? 'forever' : days(d.days)}</td>
                <td className="is-dim">{d.cutoff ? formatDateTime(d.cutoff, false) : '–'}</td>
                <td className="is-num is-right">{(d.deleted ?? 0).toLocaleString('en-US')}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}
