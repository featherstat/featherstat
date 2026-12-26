// Settings → Audit log (admins): who did what on this server, and when. One log for
// everything (docs/PROJECTS.md, "Audit log").
import { useEffect, useState } from 'react';
import { getAudit } from '../../api/client';
import type { AuditEntry } from '../../api/types';
import { Icon } from '../../components/Icon';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime } from '../../lib/format';
import { errorMessage, useDebounced } from '../../lib/hooks';

const FILTERS: { value: string; label: string }[] = [
  { value: '', label: 'Everything' },
  { value: 'login', label: 'Sign-ins' },
  { value: 'user', label: 'People' },
  { value: 'invitation', label: 'Invitations' },
  { value: 'project', label: 'Projects' },
  { value: 'source', label: 'Sources' },
  { value: 'key', label: 'Keys' },
  { value: 'session', label: 'Sign-outs' },
  { value: 'password', label: 'Passwords' },
  { value: 'dashboard', label: 'Dashboards' },
  { value: 'alert', label: 'Alerts' },
  { value: 'channel', label: 'Channels' },
  { value: 'monitor', label: 'Monitors' },
  { value: 'sql', label: 'SQL' },
  { value: 'site', label: 'Ingest rules' },
  { value: 'settings', label: 'Settings' },
  { value: 'privacy', label: 'Privacy requests' },
  { value: 'retention', label: 'Retention runs' },
  { value: 'admin', label: 'Backups and maintenance' },
  { value: 'access', label: 'Refused requests' },
  { value: 'setup', label: 'Setup' },
];

const WORDS: Record<string, string> = {
  setup: 'Set up the server',
  migration: 'Took in an existing database',
  'invitation.create': 'Created an invitation',
  'invitation.accept': 'Accepted an invitation',
  'invitation.revoke': 'Revoked an invitation',
  'project.create': 'Added a project',
  'project.update': 'Renamed a project',
  'project.remove': 'Removed a project',
  'project.restore': 'Restored a project',
  'project.import': 'Imported a project',
  'project.export': 'Exported a project',
  'project.adopt': 'Filed rows under a project',
  'source.create': 'Added a source',
  'source.update': 'Changed a source',
  'source.remove': 'Removed a source',
  'source.restore': 'Restored a source',
  'key.rotate': 'Rotated a source’s key',
  'user.disable': 'Disabled an account',
  'user.enable': 'Enabled an account',
  'setup.failed': 'Tried a wrong setup token',
  login: 'Signed in',
  'login.failed': 'Sign-in failed',
  'login.blocked': 'Sign-in refused (too many attempts)',
  logout: 'Signed out',
  'password.change': 'Changed their password',
  'password.change_failed': 'Password change failed',
  'account.update': 'Changed their name',
  'session.revoke': 'Signed a session out',
  'session.revoke_all': 'Signed out everywhere',
  'user.create': 'Added a person',
  'user.update': 'Changed a person',
  'user.role': 'Changed a role',
  'user.password': 'Set someone’s password',
  'user.delete': 'Removed a person',
  'key.create': 'Created a key',
  'key.revoke': 'Revoked a key',
  'dashboard.create': 'Created a dashboard',
  'dashboard.update': 'Changed a dashboard',
  'dashboard.delete': 'Deleted a dashboard',
  'alert.create': 'Created an alert',
  'alert.update': 'Changed an alert',
  'alert.delete': 'Deleted an alert',
  'alert.mute': 'Muted an alert',
  'alert.unmute': 'Unmuted an alert',
  'channel.create': 'Created a channel',
  'channel.update': 'Changed a channel',
  'channel.delete': 'Deleted a channel',
  'channel.test': 'Sent a test notification',
  'monitor.create': 'Created a monitor',
  'monitor.update': 'Changed a monitor',
  'monitor.delete': 'Deleted a monitor',
  'sql.run': 'Ran SQL',
  'sql.refused': 'SQL refused',
  'perf.reset': 'Reset the latency statistics',
  'admin.backup': 'Took a backup',
  'admin.rebuild': 'Rebuilt the rollups',
  'admin.clear_cache': 'Cleared the query cache',
  'site.create': 'Set a project’s ingest rules',
  'site.update': 'Changed a project’s ingest rules',
  'site.delete': 'Removed a project’s ingest rules',
  'settings.update': 'Changed settings',
  'privacy.export': 'Exported a person’s data',
  'privacy.erase': 'Erased a person’s data',
  'retention.run': 'Deleted expired rows',
  'access.denied': 'Request refused',
};

const BAD = new Set(['login.failed', 'login.blocked', 'setup.failed', 'access.denied', 'sql.refused', 'password.change_failed']);

function who(e: AuditEntry): string {
  if (e.kind === 'cli') return 'Command line';
  if (e.kind === 'local') return 'This computer (demo mode)';
  if (e.kind === 'shared') return 'Shared password';
  if (e.kind === 'key') return `API key “${e.actor.replace(/^key:/, '')}”`;
  return e.actor || 'Not signed in';
}

function detail(e: AuditEntry): { text: string; mono: boolean } {
  const d = e.detail ?? {};
  if (typeof d.sql === 'string') return { text: d.sql, mono: true };
  if (e.action === 'access.denied') return { text: `${e.target}${d.reason === 'csrf' ? ': did not come from the dashboard' : ': role not allowed'}`, mono: true };
  const parts: string[] = [];
  for (const k of ['name', 'title', 'email', 'project', 'source', 'slug', 'was', 'role', 'scope', 'site', 'type', 'file', 'sessions', 'password', 'by']) {
    const v = d[k];
    if (v === undefined || v === null || v === '') continue;
    parts.push(k === 'name' || k === 'title' || k === 'email' ? String(v) : `${k}: ${String(v)}`);
  }
  if (parts.length === 0 && e.target) parts.push(e.target);
  return { text: parts.join(' · '), mono: false };
}

export default function AuditSection() {
  const fetchLog = getAudit;
  const filters = FILTERS;
  const [action, setAction] = useState('');
  const [text, setText] = useState('');
  const q = useDebounced(text, 250);
  const [entries, setEntries] = useState<AuditEntry[] | null>(null);
  const [next, setNext] = useState<string | null>(null);
  const [days, setDays] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [nonce, setNonce] = useState(0);

  useEffect(() => {
    const ac = new AbortController();
    setBusy(true);
    fetchLog({ action, q, limit: 100 }, ac.signal).then(
      (r) => {
        setEntries(r.entries);
        setNext(r.next);
        setDays(r.retention_days);
        setError(null);
        setBusy(false);
      },
      (e) => {
        if (ac.signal.aborted) return;
        setError(errorMessage(e));
        setBusy(false);
      },
    );
    return () => ac.abort();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [action, q, nonce]);

  const more = async () => {
    if (!next) return;
    setBusy(true);
    try {
      const r = await fetchLog({ action, q, limit: 100, before: next });
      setEntries((old) => [...(old ?? []), ...r.entries]);
      setNext(r.next);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="set-stack">
      <div className="set-filters">
        <select className="select" aria-label="Kind of entry" value={action} onChange={(e) => setAction(e.target.value)}>
          {filters.map((f) => <option key={f.value} value={f.value}>{f.label}</option>)}
        </select>
        <input className="input set-filters__q" type="search" placeholder="Search people, addresses, names, SQL…" aria-label="Search the audit log" value={text} onChange={(e) => setText(e.target.value)} />
        <button type="button" className="btn" onClick={() => setNonce((n) => n + 1)} disabled={busy}><Icon name="refresh" size={14} /> Refresh</button>
      </div>
      <section className="panel set-card">
        {!entries ? (
          <div className="set__state">{error ? <ErrorState message={error} onRetry={() => setNonce((n) => n + 1)} /> : <Loading label="Loading the audit log" />}</div>
        ) : entries.length === 0 ? (
          <p className="set-empty">{action || q ? 'Nothing matches.' : 'Nothing has been recorded yet.'}</p>
        ) : (
          <table className="list set-audit">
            <thead>
              <tr>
                <th style={{ width: 150 }}>When</th>
                <th style={{ width: '22%' }}>Who</th>
                <th style={{ width: '22%' }}>What</th>
                <th>Details</th>
                <th style={{ width: 120 }}>Address</th>
              </tr>
            </thead>
            <tbody>
              {entries.map((e) => {
                const d = detail(e);
                return (
                  <tr key={e.id}>
                    <td className="is-dim" title={formatAgo(e.ts)}>{formatDateTime(e.ts)}</td>
                    <td className="set-audit__who" title={who(e)}>{who(e)}</td>
                    <td><span className={BAD.has(e.action) ? 'set-audit__bad' : undefined} title={e.action}>{WORDS[e.action] ?? e.action}</span></td>
                    <td className={`set-audit__detail${d.mono ? ' set-mono' : ''}`} title={d.text}>{d.text}</td>
                    <td className="is-num is-dim">{e.ip || '–'}</td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        )}
        {entries && error && <p className="set-error set-error--pad" role="alert">{error}</p>}
        {next && <button type="button" className="dtable__more set-more" disabled={busy} onClick={() => void more()}>{busy ? 'Loading…' : 'Show older entries'}</button>}
      </section>
      {days !== null && (
        <p className="set-dim set-foot">
          {days === 0 ? 'Entries are kept forever.' : `Entries are kept for ${days} days.`}{' '}
          Sign-ins and failed sign-ins, changes to people, invitations, projects, sources and keys, dashboards, alerts, channels and monitors, settings, backups, every SQL statement, and everything done on the command line are recorded. Passwords and keys never are.
        </p>
      )}
    </div>
  );
}
