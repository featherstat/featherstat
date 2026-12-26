// Settings → API keys (admins): keys for scripts. A key is shown once, when it is made; the
// server keeps only a fingerprint of it. The keys that send data belong to sources and are
// made on the Projects page; they are listed here too (`GET /api/keys` lists every key).
import { useState } from 'react';
import { Link } from 'react-router-dom';
import { createKey, listKeys, revokeKey } from '../../api/client';
import type { ApiKey, KeyScope } from '../../api/types';
import { Icon } from '../../components/Icon';
import { Modal, Segmented } from '../../components/Overlay';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime } from '../../lib/format';
import { errorMessage, useAsync } from '../../lib/hooks';
import { findProject, useScope } from '../../store/scope';
import { Confirm, CopyBox, Notice } from './bits';

const SCOPE_WORD: Record<KeyScope, string> = { ingest: 'Send data', read: 'Read', admin: 'Admin' };
const SCOPE_HELP: Record<KeyScope, string> = {
  ingest: 'May only send events, requests, logs and metrics (/api/ingest/* and the OpenTelemetry endpoints). Cannot read anything. It decides the project, but not the source: for that, use a source’s own key from the Projects page.',
  read: 'For scripts and other tools that read: may do what a viewer may, run queries and open dashboards. Cannot change anything or send data.',
  admin: 'May do everything an admin may, and send data. For automation you trust completely, such as backup scripts.',
};

export default function KeysSection() {
  const keys = useAsync((signal) => listKeys(signal), []);
  const [adding, setAdding] = useState(false);
  const [revoking, setRevoking] = useState<ApiKey | null>(null);
  const [fresh, setFresh] = useState<ApiKey | null>(null);
  if (!keys.data) {
    return <section className="panel set__state">{keys.error ? <ErrorState message={keys.error} onRetry={keys.reload} /> : <Loading label="Loading keys" />}</section>;
  }
  const projects = useScope.getState().projects;
  const sourceName = (k: ApiKey): string | null => {
    if (!k.source) return null;
    const src = findProject(projects, k.project ?? k.site)?.sources.find((x) => x.id === k.source);
    return src ? src.name : 'a removed source';
  };
  const list = keys.data.keys;
  const active = list.filter((k) => !k.revoked_at);
  return (
    <div className="set-stack">
      {keys.data.ingest_open && (
        <Notice tone="warn">
          <b>Demo mode: sending data needs no key.</b> This server was started with <code>--demo</code>, so anything on this computer can post events, logs and metrics to it. A server set up normally refuses everything that carries no key.
        </Notice>
      )}
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">{active.length} active {active.length === 1 ? 'key' : 'keys'}</h3>
            <p className="set-text">Every key of this server. Send one as <code>Authorization: Bearer &lt;key&gt;</code>. Keys that send data normally belong to a source and are made, rotated and shown with their snippet on the <Link to="/projects">Projects page</Link>. Make a key here for a script that reads data or manages the server.</p>
          </div>
          <button type="button" className="btn btn--primary" onClick={() => setAdding(true)}><Icon name="plus" size={14} /> New key</button>
        </div>
        {list.length === 0 ? (
          <p className="set-empty">No keys yet.</p>
        ) : (
          <table className="list">
            <thead>
              <tr>
                <th>Key</th>
                <th style={{ width: 110 }}>May</th>
                <th>Last used</th>
                <th>Made</th>
                <th style={{ width: 150 }} />
              </tr>
            </thead>
            <tbody>
              {list.map((k) => (
                <tr key={k.id} className={k.revoked_at ? 'set-row--off' : undefined}>
                  <td>
                    <span className="list__title">{k.name}</span>
                    {(k.project ?? k.site) && <span className="tag tag--static set-you" title={k.source ? 'The key of a source: what is sent with it is filed under this project and source' : 'What is sent with this key is filed under this project'}>{findProject(projects, k.project ?? k.site)?.name ?? k.project ?? k.site}{k.source ? ` · ${sourceName(k)}` : ''}</span>}
                    <span className="list__desc set-mono">{k.builtin ? 'set in the server’s settings' : `${k.prefix}…`}</span>
                  </td>
                  <td><span className={`tag${k.scope === 'admin' ? ' is-on' : ''}`} title={SCOPE_HELP[k.scope]}>{SCOPE_WORD[k.scope]}</span></td>
                  <td className="is-dim" title={k.last_used ? formatDateTime(k.last_used) : undefined}>{k.builtin ? '–' : k.last_used ? formatAgo(k.last_used) : 'Never'}</td>
                  <td className="is-dim" title={k.created_at ? formatDateTime(k.created_at) : undefined}>{k.created_at ? `${formatAgo(k.created_at)} · ${k.created_by}` : k.created_by}</td>
                  <td className="is-right">
                    {k.revoked_at ? (
                      <span className="set-revoked" title={formatDateTime(k.revoked_at)}>Revoked {formatAgo(k.revoked_at)}</span>
                    ) : k.builtin ? (
                      <span className="tag tag--static" title="Remove the FEATHERSTAT_INGEST_TOKEN setting and restart the server to retire this key">Built in</span>
                    ) : (
                      <button type="button" className="btn btn--sm" onClick={() => setRevoking(k)}>Revoke</button>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </section>
      <p className="set-dim set-foot">“Last used” is updated about twice a minute. A revoked key stays in the list so the audit log still makes sense.</p>

      {adding && <KeyForm onClose={() => setAdding(false)} onCreated={(k) => { setAdding(false); setFresh(k); keys.reload(); }} />}
      {fresh?.token && <Reveal apiKey={fresh} onClose={() => setFresh(null)} />}
      {revoking && (
        <Confirm title={`Revoke “${revoking.name}”?`} action="Revoke key" run={() => revokeKey(revoking.id)} onClose={() => setRevoking(null)} onDone={() => { setRevoking(null); keys.reload(); }}>
          <p>The key stops working at once. Whatever uses it will be refused until you give it a new key. This cannot be undone.</p>
        </Confirm>
      )}
    </div>
  );
}

function KeyForm({ onClose, onCreated }: { onClose: () => void; onCreated: (k: ApiKey) => void }) {
  const [name, setName] = useState('');
  const [scope, setScope] = useState<KeyScope>('read');
  const [project, setProject] = useState('');
  const projects = useScope((s) => s.projects);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onCreated(await createKey({ name: name.trim(), scope, project: scope === 'ingest' && project ? project : undefined }));
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title="New API key"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !name.trim()} onClick={() => void save()}>{busy ? 'Creating…' : 'Create key'}</button>
        </>
      }
    >
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); if (name.trim() && !busy) void save(); }}>
        <label className="field">
          <span className="field__label">Name</span>
          <input className="input" autoFocus value={name} maxLength={80} placeholder="e.g. Nightly report script, Backup job" onChange={(e) => setName(e.target.value)} />
          <span className="field__hint">Say what will use it, so you know later what breaks if you revoke it.</span>
        </label>
        <div className="field">
          <span className="field__label">What it may do</span>
          <Segmented ariaLabel="Scope" value={scope} onChange={setScope} options={(['read', 'admin', 'ingest'] as KeyScope[]).map((s) => ({ value: s, label: SCOPE_WORD[s] }))} />
          <span className="field__hint">{SCOPE_HELP[scope]}</span>
        </div>
        {scope === 'ingest' && (
          <label className="field">
            <span className="field__label">Project</span>
            <select className="select" value={project} onChange={(e) => setProject(e.target.value)}>
              <option value="">What the sender says</option>
              {projects.map((p) => <option key={p.id} value={p.slug}>{p.name}</option>)}
            </select>
            <span className="field__hint">With a project, everything sent with this key is filed under it, whatever the sender names. The source is then taken from the row’s platform or service.</span>
          </label>
        )}
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}

function Reveal({ apiKey, onClose }: { apiKey: ApiKey; onClose: () => void }) {
  const example =
    apiKey.scope === 'ingest'
      ? `curl -X POST ${location.origin}/api/ingest/logs \\\n  -H "Authorization: Bearer ${apiKey.token}" \\\n  -H "Content-Type: application/json" \\\n  -d '{"logs":[{"service":"api","level":"info","message":"hello"}]}'`
      : `curl ${location.origin}/api/dashboards \\\n  -H "Authorization: Bearer ${apiKey.token}"`;
  return (
    <Modal title={`Key “${apiKey.name}” created`} onClose={onClose} footer={<button type="button" className="btn btn--primary" onClick={onClose}>I have copied it</button>}>
      <div className="set-form">
        <Notice tone="warn"><b>Copy the key now.</b> This is the only time it is shown: the server keeps a fingerprint of it, not the key itself. If you lose it, revoke it and make a new one.</Notice>
        <div className="field"><span className="field__label">Key</span><CopyBox value={apiKey.token ?? ''} label="API key" /></div>
        <div className="field">
          <span className="field__label">Try it</span>
          <pre className="set-pre">{example}</pre>
          {apiKey.scope === 'ingest' && <span className="field__hint">For the Featherstat agent and OpenTelemetry exporters, set it as <code>FEATHERSTAT_INGEST_TOKEN</code> / the <code>Authorization=Bearer …</code> header.</span>}
        </div>
      </div>
    </Modal>
  );
}
