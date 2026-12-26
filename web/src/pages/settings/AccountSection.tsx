// Settings → My account: name, password, and the places this person is signed in.
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { changePassword, getAccount, revokeMySession, signOutEverywhere, updateAccount } from '../../api/client';
import type { Role, SessionInfo } from '../../api/types';
import { Icon } from '../../components/Icon';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime } from '../../lib/format';
import { errorMessage, useAsync } from '../../lib/hooks';
import { ROLE_HELP, ROLE_WORD, signOut, useAuth } from '../../store/auth';
import { Confirm, describeAgent, Notice } from './bits';

export default function AccountSection() {
  const me = useAuth((s) => s.me);
  const kind = me?.user?.kind;
  if (kind === 'local') {
    return (
      <section className="panel panel--pad set-card">
        <h3 className="set-card__title">Demo mode: nobody signs in</h3>
        <p className="set-text">This server runs with <code>--demo</code>, so there are no accounts and it is open to anyone using this computer. Restart it without <code>--demo</code> to set up an admin and sign-in.</p>
      </section>
    );
  }
  if (kind !== 'user') {
    return (
      <section className="panel panel--pad set-card">
        <h3 className="set-card__title">{kind === 'shared' ? 'You are signed in with the shared password' : 'No account'}</h3>
        <p className="set-text">
          {kind === 'shared'
            ? 'The shared password has no account of its own, so there is nothing to change here. An admin can invite you under Settings → People; you then sign in with your own email and password.'
            : 'There is no personal account behind this sign-in.'}
        </p>
        {me?.user?.role === 'admin' && <p><Link className="btn" to="/settings/users">Go to People</Link></p>}
      </section>
    );
  }
  return <Account />;
}

function Account() {
  const acct = useAsync((signal) => getAccount(signal), []);
  const [confirmAll, setConfirmAll] = useState(false);
  if (!acct.data) {
    return <section className="panel set__state">{acct.error ? <ErrorState message={acct.error} onRetry={acct.reload} /> : <Loading />}</section>;
  }
  const { user, sessions, session_days } = acct.data;
  return (
    <div className="set-stack">
      <Profile name={user.name} email={user.email} role={user.role} onSaved={acct.reload} />
      <Password />
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Where you are signed in</h3>
            <p className="set-text">Each browser you sign in with is listed here. A session ends after {session_days} days without use.</p>
          </div>
          <div className="set-card__actions">
            <button type="button" className="btn" onClick={() => void signOut()}>Sign out</button>
            <button type="button" className="btn" onClick={() => setConfirmAll(true)}><Icon name="logout" size={14} /> Sign out everywhere</button>
          </div>
        </div>
        <Sessions sessions={sessions} onChanged={acct.reload} />
      </section>
      {confirmAll && (
        <Confirm
          title="Sign out everywhere?"
          action="Sign out everywhere"
          run={signOutEverywhere}
          onClose={() => setConfirmAll(false)}
          onDone={() => void signOut()}
        >
          <p>Every browser signed in to your account is signed out, this one included. You will need your password to come back.</p>
        </Confirm>
      )}
    </div>
  );
}

function Profile({ name, email, role, onSaved }: { name: string; email: string; role: Role; onSaved: () => void }) {
  const [value, setValue] = useState(name);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  useEffect(() => setValue(name), [name]);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await updateAccount(value.trim());
      setSaved(true);
      onSaved();
      void useAuth.getState().load();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="panel panel--pad set-card">
      <h3 className="set-card__title">Profile</h3>
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="field">
          <span className="field__label">Name</span>
          <input className="input" value={value} maxLength={80} onChange={(e) => { setValue(e.target.value); setSaved(false); }} />
        </label>
        <label className="field">
          <span className="field__label">Email</span>
          <input className="input" value={email} readOnly disabled />
          <span className="field__hint">You sign in with this. An admin can change it.</span>
        </label>
        <div className="field">
          <span className="field__label">Role</span>
          <span className="set-role"><span className={`tag${role === 'admin' ? ' is-on' : ''}`}>{ROLE_WORD[role]}</span> <span className="set-dim">{ROLE_HELP[role]}</span></span>
        </div>
        {error && <p className="set-error" role="alert">{error}</p>}
        <div className="set-form__foot">
          <button type="submit" className="btn btn--primary" disabled={busy || !value.trim() || value.trim() === name}>{busy ? 'Saving…' : 'Save name'}</button>
          {saved && <span className="set-ok" role="status"><Icon name="check" size={13} /> Saved</span>}
        </div>
      </form>
    </section>
  );
}

function Password() {
  const min = useAuth((s) => s.me?.min_password ?? 10);
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [again, setAgain] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState(false);
  const tooShort = next.length > 0 && next.length < min;
  const mismatch = again.length > 0 && again !== next;
  const save = async () => {
    setBusy(true);
    setError(null);
    setDone(false);
    try {
      await changePassword(current, next);
      setCurrent('');
      setNext('');
      setAgain('');
      setDone(true);
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <section className="panel panel--pad set-card">
      <h3 className="set-card__title">Password</h3>
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); void save(); }}>
        <label className="field">
          <span className="field__label">Current password</span>
          <input className="input" type="password" autoComplete="current-password" value={current} onChange={(e) => setCurrent(e.target.value)} />
        </label>
        <label className="field">
          <span className="field__label">New password</span>
          <input className="input" type="password" autoComplete="new-password" value={next} onChange={(e) => setNext(e.target.value)} />
          <span className={`field__hint${tooShort ? ' is-bad' : ''}`}>At least {min} characters. A few unrelated words work well.</span>
        </label>
        <label className="field">
          <span className="field__label">New password again</span>
          <input className="input" type="password" autoComplete="new-password" value={again} onChange={(e) => setAgain(e.target.value)} />
          {mismatch && <span className="field__hint is-bad">The two passwords are not the same.</span>}
        </label>
        {error && <p className="set-error" role="alert">{error}</p>}
        {done && <Notice tone="good">Password changed. Other browsers signed in to your account were signed out.</Notice>}
        <div className="set-form__foot">
          <button type="submit" className="btn btn--primary" disabled={busy || !current || next.length < min || again !== next}>{busy ? 'Changing…' : 'Change password'}</button>
        </div>
      </form>
    </section>
  );
}

export function Sessions({ sessions, onChanged, withUser }: { sessions: SessionInfo[]; onChanged: () => void; withUser?: (s: SessionInfo) => Promise<unknown> }) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const end = async (s: SessionInfo) => {
    setBusy(s.id);
    setError(null);
    try {
      await (withUser ? withUser(s) : revokeMySession(s.id));
      onChanged();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(null);
    }
  };
  if (sessions.length === 0) return <p className="set-empty">Not signed in anywhere.</p>;
  return (
    <>
      {error && <p className="set-error set-error--pad" role="alert">{error}</p>}
      <table className="list">
        <thead>
          <tr>
            {withUser && <th>Who</th>}
            <th>Browser</th>
            <th>Address</th>
            <th>Signed in</th>
            <th>Last active</th>
            <th style={{ width: 120 }} />
          </tr>
        </thead>
        <tbody>
          {sessions.map((s) => (
            <tr key={s.id}>
              {withUser && <td><span className="list__title">{s.name}</span>{s.email && <span className="list__desc">{s.email}</span>}</td>}
              <td title={s.user_agent}>{describeAgent(s.user_agent)}</td>
              <td className="is-num">{s.ip || '–'}</td>
              <td className="is-dim" title={formatDateTime(s.created_at)}>{formatAgo(s.created_at)}</td>
              <td className="is-dim" title={formatDateTime(s.last_seen)}>{formatAgo(s.last_seen)}</td>
              <td className="is-right">
                {s.current ? <span className="tag is-on">This browser</span> : <button type="button" className="btn btn--sm" disabled={busy === s.id} onClick={() => void end(s)}>Sign out</button>}
              </td>
            </tr>
          ))}
        </tbody>
      </table>
    </>
  );
}
