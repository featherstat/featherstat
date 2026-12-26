// Settings → People (admins): who can sign in and with which role, the invitation links that
// are out, and where people are signed in (docs/PROJECTS.md, "Members").
import { useState } from 'react';
import { ApiError, createInvitation, createUser, deleteUser, listAllSessions, listInvitations, listUsers, revokeInvitation, revokeSession, signOutUser, updateUser } from '../../api/client';
import type { Invitation, InvitationsResponse, Member, Role } from '../../api/types';
import { Icon } from '../../components/Icon';
import { Menu, Modal, Segmented } from '../../components/Overlay';
import { ErrorState, Loading } from '../../components/States';
import { formatAgo, formatDateTime } from '../../lib/format';
import { errorMessage, useAsync } from '../../lib/hooks';
import { inviteLink } from '../../lib/snippet';
import { ROLE_HELP, ROLE_WORD, useAuth } from '../../store/auth';
import { Sessions } from './AccountSection';
import { Confirm, CopyBox, Notice, randomPassword } from './bits';

const ROLES: Role[] = ['viewer', 'editor', 'admin'];

export default function UsersSection() {
  const me = useAuth((s) => s.me);
  if (me?.demo) {
    return (
      <section className="panel panel--pad set-card">
        <h3 className="set-card__title">Demo mode has no accounts</h3>
        <p className="set-text">This server runs with <code>--demo</code>: nobody signs in, and it is open to anyone using this computer. To have accounts and invitations, restart it without <code>--demo</code>; the first visit then asks you to set it up.</p>
      </section>
    );
  }
  return <Members />;
}

function Members() {
  const me = useAuth((s) => s.me);
  const users = useAsync((signal) => listUsers(signal), []);
  const invites = useAsync((signal) => listInvitations(signal), []);
  const sessions = useAsync((signal) => listAllSessions(signal), []);
  const [inviting, setInviting] = useState(false);
  const [adding, setAdding] = useState(false);
  const [editing, setEditing] = useState<Member | null>(null);
  const [removing, setRemoving] = useState<Member | null>(null);
  const [signingOut, setSigningOut] = useState<Member | null>(null);
  const [toggling, setToggling] = useState<Member | null>(null);
  const reload = () => {
    users.reload();
    sessions.reload();
    invites.reload();
  };
  if (!users.data) {
    return <section className="panel set__state">{users.error ? <ErrorState message={users.error} onRetry={users.reload} /> : <Loading label="Loading people" />}</section>;
  }
  const list = users.data.users;
  // the server always keeps one admin who can sign in (a disabled one does not count)
  const admins = list.filter((u) => u.role === 'admin' && !u.disabled).length;
  return (
    <div className="set-stack">
      {users.data.shared_password && (
        <Notice tone="warn">
          <b>The shared password is still switched on.</b> Anyone who knows it signs in as {ROLE_WORD[users.data.shared_password].toLowerCase()}, and the audit log cannot tell those people apart. Once everyone has an account, remove the <code>FEATHERSTAT_PASSWORD</code> setting and restart the server.
        </Notice>
      )}
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">{list.length} {list.length === 1 ? 'person' : 'people'}</h3>
            <p className="set-text">Everyone here sees every project. A person has one role for the whole server; it decides what they may change.</p>
          </div>
          <div className="set-card__actions">
            <button type="button" className="btn" onClick={() => setAdding(true)}>Add directly</button>
            <button type="button" className="btn btn--primary" onClick={() => setInviting(true)}><Icon name="link" size={14} /> Invite by link</button>
          </div>
        </div>
        <table className="list" data-testid="members">
          <thead>
            <tr>
              <th>Person</th>
              <th style={{ width: 110 }}>Role</th>
              <th>Last active</th>
              <th>Joined</th>
              <th className="list__menu" />
            </tr>
          </thead>
          <tbody>
            {list.map((u) => {
              const self = me?.user?.id === u.id;
              return (
                <tr key={u.id}>
                  <td>
                    <span className="list__title">{u.name || u.email}</span>
                    {self && <span className="tag tag--static set-you">You</span>}
                    {u.disabled && <span className="tag tag--static set-you" title="This person cannot sign in until an admin enables the account again">Disabled</span>}
                    <span className="list__desc">{u.email}</span>
                  </td>
                  <td><span className={`tag${u.role === 'admin' ? ' is-on' : ''}`} title={ROLE_HELP[u.role]}>{ROLE_WORD[u.role]}</span></td>
                  <td className="is-dim">{u.last_seen ? formatAgo(u.last_seen) : 'Not signed in'}</td>
                  <td className="is-dim" title={formatDateTime(u.created_at)}>{formatAgo(u.created_at)}</td>
                  <td className="is-right">
                    <Menu
                      trigger={({ toggle, open }) => (
                        <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={toggle} aria-label={`Actions for ${u.name || u.email}`}><Icon name="more" /></button>
                      )}
                      items={[
                        { label: 'Edit and change role', icon: 'edit', onSelect: () => setEditing(u) },
                        { label: 'Sign out everywhere', icon: 'logout', disabled: !u.sessions, onSelect: () => setSigningOut(u) },
                        u.disabled
                          ? { label: 'Enable sign-in', icon: 'play', divider: true, onSelect: () => setToggling(u) }
                          : { label: 'Disable sign-in', icon: 'pause', divider: true, disabled: self, hint: self ? 'You cannot disable your own account' : undefined, onSelect: () => setToggling(u) },
                        { label: 'Remove person', icon: 'trash', danger: true, onSelect: () => setRemoving(u) },
                      ]}
                    />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>

      <Invitations data={invites.data} error={invites.error} onRetry={invites.reload} onChanged={invites.reload} onInvite={() => setInviting(true)} />

      <section className="panel panel--pad set-card">
        <h3 className="set-card__title">What each role may do</h3>
        <dl className="set-roles">
          {(['admin', 'editor', 'viewer'] as Role[]).map((r) => (
            <div key={r}><dt><span className={`tag${r === 'admin' ? ' is-on' : ''}`}>{ROLE_WORD[r]}</span></dt><dd>{ROLE_HELP[r]}</dd></div>
          ))}
        </dl>
        {me && me.sql_role !== 'editor' && <p className="set-dim">On this server the SQL page is for {ROLE_WORD[me.sql_role].toLowerCase()}s{me.sql_role === 'viewer' ? ' and up' : ' only'} (the <code>FEATHERSTAT_SQL_ROLE</code> setting).</p>}
        <p className="set-dim">A role is for the whole server, and everyone who is signed in sees every project. The server always keeps one admin who can sign in: the last one cannot be removed, disabled or given another role.</p>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Signed in now</h3>
            <p className="set-text">Everyone’s open sessions. Signing one out takes effect at once.</p>
          </div>
        </div>
        {sessions.data ? (
          <Sessions sessions={sessions.data.sessions} onChanged={reload} withUser={(s) => revokeSession(s.id)} />
        ) : sessions.error ? (
          <ErrorState message={sessions.error} onRetry={sessions.reload} />
        ) : (
          <Loading />
        )}
      </section>

      {inviting && <InviteForm defaultDays={invites.data?.default_days ?? 7} smtp={invites.data?.smtp ?? false} onClose={() => setInviting(false)} onCreated={invites.reload} />}
      {adding && <UserForm user={null} lastAdmin={false} onClose={() => setAdding(false)} onSaved={() => { reload(); }} />}
      {editing && <UserForm user={editing} lastAdmin={editing.role === 'admin' && !editing.disabled && admins === 1} onClose={() => setEditing(null)} onSaved={() => { setEditing(null); reload(); void useAuth.getState().load(); }} />}
      {removing && (
        <Confirm title={`Remove ${removing.name || removing.email}?`} action="Remove person" run={() => deleteUser(removing.id).catch(plain409)} onClose={() => setRemoving(null)} onDone={() => { setRemoving(null); reload(); void useAuth.getState().load(); }}>
          <p>The account of <b>{removing.email}</b> is deleted and signed out everywhere, at once. Dashboards and alerts they made stay.</p>
          <p>To keep the account but stop it signing in, disable it instead.</p>
        </Confirm>
      )}
      {toggling && (
        <Confirm
          title={toggling.disabled ? `Let ${toggling.name || toggling.email} sign in again?` : `Disable ${toggling.name || toggling.email}?`}
          action={toggling.disabled ? 'Enable sign-in' : 'Disable sign-in'}
          danger={!toggling.disabled}
          run={() => updateUser(toggling.id, { disabled: !toggling.disabled }).catch(plain409)}
          onClose={() => setToggling(null)}
          onDone={() => { setToggling(null); reload(); }}
        >
          {toggling.disabled ? (
            <p><b>{toggling.email}</b> can sign in again with the password they had, as {ROLE_WORD[toggling.role].toLowerCase()}.</p>
          ) : (
            <p><b>{toggling.email}</b> is signed out everywhere and cannot sign in until an admin enables the account again. Nothing they made is deleted.</p>
          )}
        </Confirm>
      )}
      {signingOut && (
        <Confirm title={`Sign ${signingOut.name || signingOut.email} out everywhere?`} action="Sign out" danger={false} run={() => signOutUser(signingOut.id)} onClose={() => setSigningOut(null)} onDone={() => { setSigningOut(null); reload(); void useAuth.getState().load(); }}>
          <p>Every browser signed in as <b>{signingOut.email}</b> is signed out. They can sign in again with their password.</p>
        </Confirm>
      )}
    </div>
  );
}

/** The server refuses to leave itself without an admin with `409` and a sentence: show a plain one
 *  whatever it said. Other refusals pass through. */
function plain409(e: unknown): never {
  if (e instanceof ApiError && e.status === 409) {
    throw new Error(/own (login|account)/i.test(e.message) ? 'You cannot disable your own account.' : 'This is the only admin who can sign in. Make someone else an admin first, then try again.');
  }
  throw e;
}

const INVITE_STATE: Record<Invitation['status'], string> = { pending: 'Waiting', accepted: 'Accepted', revoked: 'Revoked', expired: 'Expired' };

function Invitations({ data, error, onRetry, onChanged, onInvite }: { data: InvitationsResponse | null; error: string | null; onRetry: () => void; onChanged: () => void; onInvite: () => void }) {
  const [revoking, setRevoking] = useState<Invitation | null>(null);
  const [all, setAll] = useState(false);
  const list = data?.invitations ?? [];
  const pending = list.filter((i) => i.status === 'pending');
  const shown = all ? list : pending;
  return (
    <section className="panel set-card">
      <div className="set-card__head">
        <div>
          <h3 className="set-card__title">Invitations</h3>
          <p className="set-text">
            An invitation is a link that lets one person create their account, with the role you chose. It works once and expires. The link itself is shown only when you create it{data?.smtp ? '; it is also emailed when you give an address' : ''}.
          </p>
        </div>
        {list.length > pending.length && (
          <button type="button" className="btn btn--sm" onClick={() => setAll((v) => !v)}>{all ? 'Only waiting ones' : `Show all ${list.length}`}</button>
        )}
      </div>
      {!data ? (
        <div className="set__state">{error ? <ErrorState message={error} onRetry={onRetry} /> : <Loading />}</div>
      ) : shown.length === 0 ? (
        <p className="set-empty">No invitation is waiting. <button type="button" className="set-linkbtn" onClick={onInvite}>Invite someone</button></p>
      ) : (
        <table className="list" data-testid="invitations">
          <thead>
            <tr>
              <th>For</th>
              <th style={{ width: 110 }}>Role</th>
              <th>State</th>
              <th>Made</th>
              <th style={{ width: 100 }} />
            </tr>
          </thead>
          <tbody>
            {shown.map((i) => (
              <tr key={i.id} className={i.status === 'pending' ? undefined : 'set-row--off'}>
                <td>
                  <span className="list__title">{i.email || 'Anyone with the link'}</span>
                  {i.accepted_by && i.accepted_by !== i.email && <span className="list__desc">used by {i.accepted_by}</span>}
                </td>
                <td><span className={`tag${i.role === 'admin' ? ' is-on' : ''}`}>{ROLE_WORD[i.role]}</span></td>
                <td className="is-dim" title={formatDateTime(i.status === 'accepted' && i.accepted_at ? i.accepted_at : i.status === 'revoked' && i.revoked_at ? i.revoked_at : i.expires_at)}>
                  {i.status === 'pending' ? `Waiting · expires ${formatDateTime(i.expires_at, false)}` : i.status === 'accepted' && i.accepted_at ? `Accepted ${formatAgo(i.accepted_at)}` : i.status === 'revoked' && i.revoked_at ? `Revoked ${formatAgo(i.revoked_at)}` : INVITE_STATE[i.status]}
                </td>
                <td className="is-dim" title={formatDateTime(i.created_at)}>{formatAgo(i.created_at)} · {i.created_by}</td>
                <td className="is-right">{i.status === 'pending' && <button type="button" className="btn btn--sm" onClick={() => setRevoking(i)}>Revoke</button>}</td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      {revoking && (
        <Confirm title="Revoke this invitation?" action="Revoke invitation" run={() => revokeInvitation(revoking.id)} onClose={() => setRevoking(null)} onDone={() => { setRevoking(null); onChanged(); }}>
          <p>The link for <b>{revoking.email || 'anyone who has it'}</b> stops working at once. Someone who already made their account with it is not affected.</p>
        </Confirm>
      )}
    </section>
  );
}

const EXPIRY: { value: number; label: string }[] = [
  { value: 1, label: '1 day' },
  { value: 7, label: '7 days' },
  { value: 30, label: '30 days' },
];

/** The link of a new invitation, to pass on. */
function InviteLinkBox({ inv }: { inv: Invitation }) {
  return (
    <div className="set-form">
      <Notice tone="warn"><b>Copy the link now.</b> It is shown only this once; the server keeps a fingerprint of it, not the link. If it gets lost, revoke the invitation and make a new one.</Notice>
      <div className="field">
        <span className="field__label">Invitation link</span>
        <CopyBox value={inviteLink(inv)} label="Invitation link" />
        <span className="field__hint">
          {inv.emailed ? <>Also emailed to <b>{inv.email}</b>. </> : 'Send it to the person yourself. '}
          Whoever opens it creates an account{inv.email ? <> for <b>{inv.email}</b></> : ''} with the role {ROLE_WORD[inv.role].toLowerCase()}. It works once, until {formatDateTime(inv.expires_at, false)}.
        </span>
      </div>
    </div>
  );
}

function InviteForm({ defaultDays, smtp, onClose, onCreated }: { defaultDays: number; smtp: boolean; onClose: () => void; onCreated: () => void }) {
  const [email, setEmail] = useState('');
  const [role, setRole] = useState<Role>('viewer');
  const [days, setDays] = useState(defaultDays);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [made, setMade] = useState<Invitation | null>(null);
  const emailBad = email.trim() !== '' && !/^\S+@\S+\.\S+$/.test(email.trim());
  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const inv = await createInvitation({ email: email.trim() || undefined, role, expires_days: days });
      setMade(inv);
      onCreated();
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  if (made) {
    return (
      <Modal title="Invitation created" onClose={onClose} footer={<button type="button" className="btn btn--primary" onClick={onClose}>I have copied it</button>}>
        <InviteLinkBox inv={made} />
      </Modal>
    );
  }
  const options = EXPIRY.some((o) => o.value === defaultDays) ? EXPIRY : [...EXPIRY, { value: defaultDays, label: `${defaultDays} days` }].sort((a, b) => a.value - b.value);
  return (
    <Modal
      title="Invite someone"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || emailBad} onClick={() => void create()}>{busy ? 'Creating…' : 'Create invitation link'}</button>
        </>
      }
    >
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); if (!busy && !emailBad) void create(); }}>
        <label className="field">
          <span className="field__label">Email (optional)</span>
          <input className="input" type="email" autoFocus autoComplete="off" value={email} placeholder="name@example.com" aria-invalid={emailBad} onChange={(e) => setEmail(e.target.value)} />
          <span className="field__hint">
            With an address, only that person can use the link{smtp ? ', and it is emailed to them' : ''}. Without one, whoever has the link can use it, so send it privately. An address that already has an account cannot be invited.
          </span>
        </label>
        <div className="field">
          <span className="field__label">Role</span>
          <Segmented ariaLabel="Role" value={role} onChange={setRole} options={ROLES.map((r) => ({ value: r, label: ROLE_WORD[r] }))} />
          <span className="field__hint">{ROLE_HELP[role]}</span>
        </div>
        <div className="field">
          <span className="field__label">The link works for</span>
          <Segmented ariaLabel="Expiry" value={days} onChange={setDays} options={options} />
        </div>
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}

function UserForm({ user, lastAdmin, onClose, onSaved }: { user: Member | null; lastAdmin: boolean; onClose: () => void; onSaved: () => void }) {
  const min = useAuth((s) => s.me?.min_password ?? 10);
  const [name, setName] = useState(user?.name ?? '');
  const [email, setEmail] = useState(user?.email ?? '');
  const [role, setRole] = useState<Role>(user?.role ?? 'viewer');
  const [password, setPassword] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  /** After creating: show the password once more so it can be passed on. */
  const [created, setCreated] = useState<{ email: string; password: string } | null>(null);
  const tooShort = password.length > 0 && password.length < min;
  const ready = email.trim() && (user ? !tooShort : password.length >= min);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      if (user) {
        await updateUser(user.id, { name: name.trim(), email: email.trim(), role: role === user.role ? undefined : role, password: password || undefined }).catch(plain409);
        onSaved();
      } else {
        const u = await createUser({ name: name.trim(), email: email.trim(), role, password });
        onSaved();
        setCreated({ email: u.email, password });
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  if (created) {
    return (
      <Modal title="Account created" size="sm" onClose={onClose} footer={<button type="button" className="btn btn--primary" onClick={onClose}>Done</button>}>
        <div className="set-form">
          <p className="set-text">Pass these on to <b>{created.email}</b> yourself. They can change the password under Settings → My account.</p>
          <div className="field"><span className="field__label">Email</span><CopyBox value={created.email} label="Email" /></div>
          <div className="field"><span className="field__label">Password</span><CopyBox value={created.password} label="Password" /></div>
        </div>
      </Modal>
    );
  }
  return (
    <Modal
      title={user ? `Edit ${user.name || user.email}` : 'Add a person directly'}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !ready} onClick={() => void save()}>{busy ? 'Saving…' : user ? 'Save' : 'Add person'}</button>
        </>
      }
    >
      <form className="set-form" onSubmit={(e) => { e.preventDefault(); if (ready && !busy) void save(); }}>
        {!user && <p className="set-text">You choose their first password and pass it on yourself. An invitation link is usually easier: the person picks their own password.</p>}
        <label className="field">
              <span className="field__label">Name</span>
              <input className="input" autoFocus value={name} maxLength={80} onChange={(e) => setName(e.target.value)} />
            </label>
            <label className="field">
              <span className="field__label">Email</span>
              <input className="input" type="email" autoComplete="off" required value={email} onChange={(e) => setEmail(e.target.value)} />
              <span className="field__hint">They sign in with this.</span>
            </label>
        <div className="field">
          <span className="field__label">Role</span>
          <Segmented ariaLabel="Role" value={role} onChange={(r) => !lastAdmin && setRole(r)} options={ROLES.map((r) => ({ value: r, label: ROLE_WORD[r] }))} />
          <span className="field__hint">{lastAdmin ? 'This is the only admin who can sign in. Make someone else an admin before changing this.' : ROLE_HELP[role]}</span>
        </div>
        <div className="field">
          <span className="field__label">{user ? 'New password' : 'Password'}</span>
          <div className="set-inline">
            <input className="input input--mono" type="text" autoComplete="off" spellCheck={false} value={password} placeholder={user ? 'Leave empty to keep the current one' : ''} onChange={(e) => setPassword(e.target.value)} />
            <button type="button" className="btn" onClick={() => setPassword(randomPassword())}>Make one up</button>
          </div>
          <span className={`field__hint${tooShort ? ' is-bad' : ''}`}>
            At least {min} characters.{user ? ' Setting a new password signs them out everywhere.' : ''}
          </span>
        </div>
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}
