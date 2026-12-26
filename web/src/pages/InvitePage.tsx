// /invite/:token — an invitation link (docs/PROJECTS.md, "Invitations"). It always creates a new
// account with the invitation's role; it cannot be used while signed in.
import { useEffect, useState, type FormEvent } from 'react';
import { useParams } from 'react-router-dom';
import { acceptInvite, getInvite } from '../api/client';
import type { InviteInfo } from '../api/types';
import { Card, NewPassword } from '../components/AuthScreens';
import { errorMessage, useAsync } from '../lib/hooks';
import { hardGo, ROLE_HELP, ROLE_WORD, signOut } from '../store/auth';

export default function InvitePage() {
  const { token = '' } = useParams();
  const info = useAsync((signal) => getInvite(token, signal), [token]);

  useEffect(() => {
    document.title = 'Invitation · Featherstat';
  }, []);

  if (info.error) {
    return (
      <Card wide onSubmit={(e) => e.preventDefault()}>
        <h1 className="login__title">This invitation link does not work</h1>
        <p className="login__text">{info.error}</p>
        <p className="login__text login__text--dim">An invitation can be used once and expires after a few days. Ask the person who sent it to make a new one under Settings → People.</p>
        <a className="btn login__go" href="/">Go to Featherstat</a>
      </Card>
    );
  }
  if (!info.data) return <div className="login" aria-busy="true" />;
  return <Invite token={token} info={info.data} />;
}

function Invite({ token, info }: { token: string; info: InviteInfo }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');

  const what = (
    <p className="login__text">
      You are invited to this Featherstat server as <b>{ROLE_WORD[info.role].toLowerCase()}</b>.
      <span className="login__text--dim"> {ROLE_HELP[info.role]}</span>
    </p>
  );

  // An invitation always creates a new account: it cannot be used while signed in.
  if (info.signed_in_as) {
    return (
      <Card wide onSubmit={(e) => e.preventDefault()}>
        <h1 className="login__title">You are already signed in</h1>
        {what}
        <p className="login__text">
          You are signed in as <b>{info.signed_in_as}</b>. An invitation creates a new account{info.email ? <> for <b>{info.email}</b></> : null}. To use it, sign out first and open the link again.
        </p>
        <button type="button" className="btn btn--primary login__go" onClick={() => void signOut(window.location.pathname)}>Sign out and continue</button>
        <a className="login__alt" href="/">Stay signed in and go to Featherstat</a>
      </Card>
    );
  }

  // The address got an account in the meantime: the invitation cannot be used.
  if (info.account_exists) {
    return (
      <Card wide onSubmit={(e) => e.preventDefault()}>
        <h1 className="login__title">You already have an account</h1>
        <p className="login__text">
          There is already an account for <b>{info.email}</b>, so this invitation is not needed. Sign in with that account. If its role should change, ask an admin.
        </p>
        <a className="btn btn--primary login__go" href="/">Go to sign in</a>
      </Card>
    );
  }

  const needEmail = !info.email;
  const emailOk = !needEmail || /^\S+@\S+\.\S+$/.test(email.trim());
  const ready = emailOk && password.length >= info.min_password && again === password;
  const join = async () => {
    setBusy(true);
    setError(null);
    try {
      await acceptInvite({ token, name: name.trim(), email: needEmail ? email.trim() : undefined, password });
      // signed in now: start with a clean page
      await hardGo('/');
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Card wide onSubmit={(e: FormEvent) => { e.preventDefault(); if (ready && !busy) void join(); }}>
      <h1 className="login__title">Create your account</h1>
      {what}
      <label className="field">
        <span className="field__label">Email</span>
        {needEmail ? (
          <input className="input" type="email" name="email" autoComplete="username" autoFocus required value={email} onChange={(e) => setEmail(e.target.value)} />
        ) : (
          <input className="input" type="email" name="email" autoComplete="username" readOnly value={info.email ?? ''} />
        )}
        <span className="field__hint">You sign in with this.{needEmail ? '' : ' The invitation was made for this address.'}</span>
      </label>
      <label className="field">
        <span className="field__label">Your name</span>
        <input className="input" name="name" autoComplete="name" autoFocus={!needEmail} maxLength={80} value={name} onChange={(e) => setName(e.target.value)} />
      </label>
      <NewPassword min={info.min_password} password={password} again={again} onPassword={setPassword} onAgain={setAgain} />
      {error && <p className="login__error" role="alert">{error}</p>}
      <button type="submit" className="btn btn--primary login__go" disabled={busy || !ready} data-testid="invite-go">{busy ? 'Creating your account…' : 'Create account and sign in'}</button>
    </Card>
  );
}
