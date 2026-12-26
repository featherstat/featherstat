// Settings → Privacy requests (admins): hand a person a copy of what is stored about them,
// or delete it, and the record of deletions.
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { eraseSubject, exportSubject, listErasures } from '../../api/client';
import type { EraseResponse, Erasure, PrivacyCounts, PrivacySubjectRequest } from '../../api/types';
import { Icon } from '../../components/Icon';
import { Modal } from '../../components/Overlay';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime, formatDuration } from '../../lib/format';
import { errorMessage, useAsync } from '../../lib/hooks';
import { Notice } from './bits';
import { ListEditor, SaveBar, useServerSettings } from './serverSettings';

const n = (v: number | undefined | null) => (v ?? 0).toLocaleString('en-US');
const total = (c: Partial<PrivacyCounts> | null | undefined) => (c?.events ?? 0) + (c?.sessions ?? 0) + (c?.logs ?? 0);
const countsText = (c: Partial<PrivacyCounts> | null | undefined) => `${n(c?.events)} events, ${n(c?.sessions)} sessions and ${n(c?.logs)} log lines`;

function who(actor: string): string {
  if (!actor || actor === 'local') return 'This computer (no sign-in)';
  if (actor.startsWith('key:')) return `API key “${actor.slice(4)}”`;
  return actor;
}

function saveFile(name: string, text: string, type: string) {
  const url = URL.createObjectURL(new Blob([text], { type }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  document.body.appendChild(a);
  a.click();
  a.remove();
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export default function PrivacySection() {
  const settings = useServerSettings();
  const log = useAsync((signal) => listErasures(signal), []);
  const [userId, setUserId] = useState('');
  const [visitorId, setVisitorId] = useState('');
  const [format, setFormat] = useState<'json' | 'ndjson'>('json');
  const [busy, setBusy] = useState<'check' | 'export' | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [found, setFound] = useState<{ subject: string; counts: PrivacyCounts } | null>(null);
  const [exported, setExported] = useState<{ file: string; counts: Partial<PrivacyCounts> | null; truncated: string[] } | null>(null);
  const [erasing, setErasing] = useState<PrivacySubjectRequest | null>(null);
  const [erased, setErased] = useState<EraseResponse | null>(null);

  const subject = (): PrivacySubjectRequest => ({ user_id: userId.trim() || undefined, visitor_id: visitorId.trim() || undefined });
  const label = userId.trim() || (visitorId.trim() ? `visitor ${visitorId.trim()}` : '');
  const ready = label !== '';
  const clear = () => { setError(null); setFound(null); setExported(null); setErased(null); };

  const check = async () => {
    clear();
    setBusy('check');
    try {
      const r = await eraseSubject({ ...subject(), dry_run: true });
      setFound({ subject: label, counts: r.would_delete ?? { events: 0, sessions: 0, logs: 0 } });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  const doExport = async () => {
    clear();
    setBusy('export');
    try {
      const r = await exportSubject({ ...subject(), format });
      const file = `featherstat-export-${label.replace(/[^A-Za-z0-9._-]+/g, '_').slice(0, 60)}-${new Date().toISOString().slice(0, 10)}.${format}`;
      let counts: Partial<PrivacyCounts> | null = null;
      let truncated: string[] = [];
      try {
        const head = JSON.parse(format === 'json' ? r.text : r.text.slice(0, r.text.indexOf('\n') > 0 ? r.text.indexOf('\n') : undefined)) as { counts?: PrivacyCounts; truncated?: string[]; export?: { counts?: PrivacyCounts; truncated?: string[] } };
        counts = head.counts ?? head.export?.counts ?? null;
        truncated = head.truncated ?? head.export?.truncated ?? [];
      } catch {
        /* the file is saved as it came */
      }
      saveFile(file, r.text, format === 'json' ? 'application/json' : 'application/x-ndjson');
      setExported({ file, counts, truncated });
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };

  if (!settings.data) {
    return <section className="panel set__state">{settings.error ? <ErrorState message={settings.error} onRetry={settings.reload} /> : <Loading label="Loading" />}</section>;
  }
  const privacy = settings.form('privacy');
  const keys = privacy.get('user_attr_keys');
  const ingest = settings.data.settings.ingest;

  return (
    <div className="set-stack">
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Find a person’s data</h3>
            <p className="set-text">
              Enter the user id your product sends for this person (<code>featherstat.identify(…)</code> in the browser, <code>user_id</code> from your backend). If your product sends email addresses as user ids, enter the address: the code it is stored under is looked up too.
            </p>
          </div>
        </div>
        <form className="set-cardbody set-subject" onSubmit={(e) => { e.preventDefault(); if (ready && !busy) void check(); }}>
          <label className="field field--grow">
            <span className="field__label">User id</span>
            <input className="input input--mono" value={userId} placeholder="u_9f2c41" spellCheck={false} autoCapitalize="off" autoComplete="off" onChange={(e) => { setUserId(e.target.value); clear(); }} />
          </label>
          <label className="field">
            <span className="field__label">Visitor id (optional)</span>
            <input className="input input--mono" value={visitorId} placeholder="number from the Events page" inputMode="numeric" spellCheck={false} autoComplete="off" onChange={(e) => { setVisitorId(e.target.value); clear(); }} />
          </label>
          <span className="field__hint set-subject__hint">A visitor id is the number shown on the Events page for someone who is not signed in. It changes every day, so it only finds one day of one browser.</span>
          <div className="set-subject__actions">
            <button type="submit" className="btn" disabled={!ready || busy !== null}><Icon name="search" size={14} /> {busy === 'check' ? 'Looking…' : 'Check what is stored'}</button>
            <span className="set-subject__export">
              <select className="select" aria-label="File format" value={format} onChange={(e) => setFormat(e.target.value as 'json' | 'ndjson')}>
                <option value="json">JSON (one document)</option>
                <option value="ndjson">NDJSON (one row per line)</option>
              </select>
              <button type="button" className="btn" disabled={!ready || busy !== null} onClick={() => void doExport()}><Icon name="download" size={14} /> {busy === 'export' ? 'Exporting…' : 'Export to a file'}</button>
            </span>
            <button type="button" className="btn btn--danger" disabled={!ready || busy !== null} onClick={() => { clear(); setErasing(subject()); }}><Icon name="trash" size={14} /> Erase…</button>
          </div>
          {busy === 'export' && <p className="set-dim">This takes a few seconds: the server first writes down what has just arrived.</p>}
          {error && <p className="set-error" role="alert">{error}</p>}
          {found && (
            <p className="set-result" data-testid="privacy-found">
              {total(found.counts) === 0 ? <>Nothing is stored for <code>{found.subject}</code>.</> : <>Stored for <code>{found.subject}</code>: <b>{countsText(found.counts)}</b>.</>}
            </p>
          )}
          {exported && (
            <p className="set-result set-ok" data-testid="privacy-exported">
              <Icon name="check" size={14} />
              <span>Saved <code>{exported.file}</code>{exported.counts ? <> with {countsText(exported.counts)}</> : null}. The file also lists what an export does not include.{exported.truncated.length > 0 ? ` Too many rows to export in full: ${exported.truncated.join(', ')} was cut at 500,000 rows.` : ''}</span>
            </p>
          )}
          {erased && <ErasedResult r={erased} />}
        </form>
      </section>

      <section className="panel set-card panel--pad">
        <h3 className="set-card__title">What counts as a person’s data</h3>
        <ul className="set-bullets">
          <li><b>Found:</b> every event that carries the user id, and every other event of the same visits, including pages viewed before the person signed in during that visit; their sessions; and log lines that carry the id under one of the attribute keys below.</li>
          <li><b>Not found:</b> visits on days when the person never signed in. Anonymous visitor ids change every day and are not linked to a user, so the software cannot know those were the same person.</li>
          <li><b>Not found:</b> log lines that mention the person only in the message text or under another attribute key; requests, metrics and uptime checks, which have no user field; and dashboard totals, which hold counts without user ids.</li>
        </ul>
        <h4 className="set-subtitle">Log attribute keys that hold a user id</h4>
        <ListEditor
          label="Add a log attribute key"
          placeholder="add a key, press Enter"
          values={keys}
          validate={(s) => (/^[A-Za-z0-9_.-]{1,128}$/.test(s) ? null : 'Use letters, digits, _ . and - only.')}
          onChange={(v) => privacy.set('user_attr_keys', v)}
        />
        {privacy.changed('user_attr_keys') && (
          <span className="set-row__default">Default: {privacy.def('user_attr_keys').join(', ')}<button type="button" className="set-linkbtn" onClick={() => privacy.reset('user_attr_keys')}>Reset to default</button></span>
        )}
      </section>
      <SaveBar s={settings} />

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Erasure log</h3>
            <p className="set-text">Every erasure made on this server: when, who asked, and how many rows went. The id itself is not kept, only a fingerprint of it. A database restored from a backup has the log as it was then, so keep your own record of requests as well.</p>
          </div>
          <button type="button" className="btn" onClick={log.reload}><Icon name="refresh" size={14} /> Refresh</button>
        </div>
        {!log.data ? (
          <div className="set__state">{log.error ? <ErrorState message={log.error} onRetry={log.reload} /> : <Loading label="Loading the erasure log" />}</div>
        ) : log.data.erasures.length === 0 ? (
          <p className="set-empty">Nothing has been erased on this server.</p>
        ) : (
          <table className="list" data-testid="erasure-log">
            <thead>
              <tr><th style={{ width: 170 }}>When</th><th>Who asked</th><th>Rows deleted</th><th style={{ width: 170 }}>Fingerprint of the id</th></tr>
            </thead>
            <tbody>
              {log.data.erasures.map((e: Erasure, i) => (
                <tr key={`${e.ts}-${i}`}>
                  <td className="is-dim" title={formatAgo(e.ts)}>{formatDateTime(e.ts)}</td>
                  <td>{who(e.actor)}</td>
                  <td>{countsText(e.detail?.deleted)}{e.detail?.visitor ? ' · by visitor id' : ''}</td>
                  <td className="set-mono is-dim" title={e.id_hash}>{e.id_hash.slice(0, 16)}…</td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>

      <section className="panel set-card panel--pad">
        <h3 className="set-card__title">Opt-out signals</h3>
        <p className="set-text">
          Browsers that send Global Privacy Control are <b>{ingest.honor_gpc ? 'not recorded' : 'recorded like any other'}</b>; browsers that send Do Not Track are <b>{ingest.honor_dnt ? 'not recorded' : 'recorded like any other'}</b>. Both are set under <Link to="/settings/ingest">Settings → Ingest rules</Link>, for the whole server or per project. Your own pages can also switch the tracker off for a visitor with <code>window.featherstatDisabled = true</code>, for example from a consent banner.
        </p>
      </section>

      {erasing && (
        <EraseDialog
          subject={erasing}
          label={label}
          onClose={() => setErasing(null)}
          onDone={(r) => { setErasing(null); setErased(r); log.reload(); }}
        />
      )}
    </div>
  );
}

function ErasedResult({ r }: { r: EraseResponse }) {
  const b = r.remains?.backups;
  return (
    <div className="set-erased" data-testid="privacy-erased">
      <p className="set-ok"><Icon name="check" size={14} /> Erased {countsText(r.deleted)} in {formatDuration(r.ms)}.</p>
      {r.rollups && <p className="set-dim">Dashboard totals were recounted for {n(r.rollups.closed_days_rebuilt)} past {r.rollups.closed_days_rebuilt === 1 ? 'day' : 'days'}{r.rollups.today_rebuilt ? ' and for today' : ''}, so charts and rows still agree.</p>}
      <h4 className="set-subtitle">What remains, as the server reports it</h4>
      <ul className="set-bullets">
        {r.journal?.note && <li>{r.journal.note}</li>}
        {r.remains?.aggregates && <li>{r.remains.aggregates}</li>}
        {b?.note && <li>{b.note}</li>}
        {r.remains?.elsewhere && <li>{r.remains.elsewhere}</li>}
        {r.remains?.new_data && <li>{r.remains.new_data}</li>}
      </ul>
    </div>
  );
}

function EraseDialog({ subject, label, onClose, onDone }: { subject: PrivacySubjectRequest; label: string; onClose: () => void; onDone: (r: EraseResponse) => void }) {
  const [counts, setCounts] = useState<PrivacyCounts | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [sure, setSure] = useState(false);

  useEffect(() => {
    const ac = new AbortController();
    eraseSubject({ ...subject, dry_run: true }, ac.signal).then(
      (r) => setCounts(r.would_delete ?? { events: 0, sessions: 0, logs: 0 }),
      (e) => !ac.signal.aborted && setError(errorMessage(e)),
    );
    return () => ac.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      onDone(await eraseSubject({ ...subject, dry_run: false }));
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const nothing = counts !== null && total(counts) === 0;

  return (
    <Modal
      title={`Erase data for ${label}?`}
      onClose={busy ? () => undefined : onClose}
      footer={
        <>
          <button type="button" className="btn" disabled={busy} onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--danger" disabled={busy || !sure || counts === null || nothing} onClick={() => void go()}>
            {busy ? 'Erasing…' : counts && !nothing ? `Erase ${n(total(counts))} rows` : 'Erase'}
          </button>
        </>
      }
    >
      <div className="set-confirm set-erase">
        {counts === null && !error ? (
          <p className="set-dim">Counting what is stored for this person…</p>
        ) : nothing ? (
          <Notice>Nothing is stored for <code>{label}</code>. There is nothing to erase.</Notice>
        ) : counts ? (
          <p data-testid="erase-counts">This deletes <b>{countsText(counts)}</b> for <code>{label}</code>. It cannot be undone.</p>
        ) : null}
        <h4 className="set-subtitle">What is removed</h4>
        <ul className="set-bullets">
          <li>Every event with this user id, and the other events of the same visits.</li>
          <li>The person’s sessions, and log lines that carry the id as an attribute.</li>
          <li>The same rows in the server’s journal of data waiting to be written.</li>
          <li>Dashboard totals are recounted for every day that still has its individual rows, so they no longer include this person.</li>
        </ul>
        <h4 className="set-subtitle">What is not removed</h4>
        <ul className="set-bullets">
          <li><b>Older totals stay.</b> For days whose individual rows had already expired, the totals cannot be recounted and are left as they are: counts and sums, with no user, visitor or session id.</li>
          <li><b>Earlier backups keep the rows</b> until they rotate out or you delete the files. If you restore a backup taken before today, erase this person again.</li>
          <li>Visits on days when the person never signed in, and text that only mentions them, such as a log message.</li>
          <li>New data. If your product keeps sending this user id, it is stored as usual.</li>
          <li>Anything outside Featherstat: your web server’s logs, your own database.</li>
          <li>The space inside the database file is reused over time. <code>featherstat compact</code> (see Retention) rewrites the file without the deleted data.</li>
        </ul>
        {counts !== null && !nothing && (
          <label className="set-check">
            <input type="checkbox" checked={sure} disabled={busy} onChange={(e) => setSure(e.target.checked)} />
            <span>I have checked the user id and want these rows deleted.</span>
          </label>
        )}
        {busy && <p className="set-dim">Erasing and recounting totals. This can take a while on a large database; keep this window open.</p>}
        {error && <p className="set-error" role="alert">{error}</p>}
      </div>
    </Modal>
  );
}
