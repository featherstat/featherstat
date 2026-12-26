// What is shown instead of the app when nobody is signed in: the sign-in form, or — on a
// server that has no admin yet — the setup screen (docs/PROJECTS.md, "First start").
import { useState, type FormEvent, type ReactNode } from 'react';
import { login, postSetup } from '../api/client';
import type { Me, SetupResponse, SourceType } from '../api/types';
import { errorMessage } from '../lib/hooks';
import { hardGo, useAuth } from '../store/auth';
import { SOURCE_TYPE_WORD } from '../store/scope';
import { KeyOnce } from './ProjectBits';
import './auth.css';

export function Brand({ collapsed }: { collapsed?: boolean }) {
  return (
    <span className="brand">
      <svg className="brand__mark" viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
        <path d="M4.500 19.500 17.200 3.200c2.900 4.600 1.300 10.300-4.300 12.300l-3.700 1.200 5.600-7.300-7.600 7.400z" fill="currentColor" />
        <path d="M4.500 19.500l-1.300 1.800" stroke="currentColor" strokeWidth="1.600" strokeLinecap="round" />
      </svg>
      {!collapsed && <span className="brand__name">feather<b>stat</b></span>}
    </span>
  );
}

/** After signing in: learn who we are; the app then renders for the first time. */
async function entered(): Promise<void> {
  await useAuth.getState().load();
}

export function Card({ children, onSubmit, wide }: { children: ReactNode; onSubmit: (e: FormEvent) => void; wide?: boolean | 'xl' | 'cols' }) {
  return (
    <div className="login">
      <form className={`login__card${wide ? ' login__card--wide' : ''}${wide === 'xl' ? ' login__card--xl' : wide === 'cols' ? ' login__card--cols' : ''}`} onSubmit={onSubmit}>
        <Brand />
        {children}
      </form>
    </div>
  );
}

/** Email and password (or only the deprecated shared password). `onDone` runs once the cookie is set. */
export function SignInFields({ me, email: fixedEmail, onDone, submitLabel = 'Sign in' }: {
  me: Pick<Me, 'shared_password'>;
  /** Sign in as exactly this address. */
  email?: string;
  onDone: () => Promise<void> | void;
  submitLabel?: string;
}) {
  const [shared, setShared] = useState(false);
  const [email, setEmail] = useState(fixedEmail ?? '');
  const [password, setPassword] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const ready = !!password && (shared || !!email.trim());
  const submit = async () => {
    setBusy(true);
    setError(null);
    try {
      await login(shared ? '' : email.trim(), password);
      await onDone();
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };
  return (
    <div className="firstadmin" onKeyDown={(e) => { if (e.key === 'Enter' && ready && !busy) { e.preventDefault(); void submit(); } }}>
      {shared ? (
        <p className="login__text">This Featherstat server still accepts a shared password. Everyone who knows it signs in the same way.</p>
      ) : (
        <label className="field">
          <span className="field__label">Email</span>
          <input className="input" type="email" name="email" autoComplete="username" autoFocus={!fixedEmail} required readOnly={!!fixedEmail} value={email} onChange={(e) => setEmail(e.target.value)} />
        </label>
      )}
      <label className="field">
        <span className="field__label">Password</span>
        <input className="input" type="password" name="password" autoComplete="current-password" autoFocus={shared || !!fixedEmail} required value={password} onChange={(e) => setPassword(e.target.value)} />
      </label>
      {error && <p className="login__error" role="alert">{error}</p>}
      <button type="button" className="btn btn--primary login__go" disabled={busy || !ready} onClick={() => void submit()}>{busy ? 'Signing in…' : submitLabel}</button>
      {me.shared_password && !fixedEmail && (
        <button type="button" className="login__alt" onClick={() => { setShared((v) => !v); setError(null); }}>
          {shared ? 'Sign in with your email instead' : 'Use the shared password instead'}
        </button>
      )}
    </div>
  );
}

export function SignIn({ me }: { me: Me }) {
  return (
    <Card onSubmit={(e) => e.preventDefault()}>
      <h1 className="login__title">Sign in</h1>
      <SignInFields me={me} onDone={entered} />
      <p className="login__foot">Forgot your password? Ask an admin to set a new one.</p>
    </Card>
  );
}

/** Name, email and a password typed twice. Shared by setup and the invitation page. */
export function NewPassword({ min, password, again, onPassword, onAgain }: { min: number; password: string; again: string; onPassword: (v: string) => void; onAgain: (v: string) => void }) {
  const tooShort = password.length > 0 && password.length < min;
  const mismatch = again.length > 0 && again !== password;
  return (
    <>
      <label className="field">
        <span className="field__label">Password</span>
        <input className="input" type="password" name="new-password" autoComplete="new-password" required value={password} onChange={(e) => onPassword(e.target.value)} />
        <span className={`field__hint${tooShort ? ' is-bad' : ''}`}>At least {min} characters.</span>
      </label>
      <label className="field">
        <span className="field__label">Password again</span>
        <input className="input" type="password" name="new-password-again" autoComplete="new-password" required value={again} onChange={(e) => onAgain(e.target.value)} />
        {mismatch && <span className="field__hint is-bad">The two passwords are not the same.</span>}
      </label>
    </>
  );
}

/** What the server makes of a name when no slug is given: lower-case letters, digits, `-`, `_`, `.`. */
export const slugOf = (s: string): string => s.trim().toLowerCase().replace(/[^a-z0-9._-]+/g, '-').replace(/^[-.]+|[-.]+$/g, '').slice(0, 64);
export const SLUG_OK = /^[a-z0-9][a-z0-9._-]{0,63}$/;
export const SLUG_HINT = 'Lower-case letters, digits and - _ . It is what every stored row carries, so it cannot be changed later. The name can.';

export const SOURCE_TYPE_HELP: Record<SourceType, string> = {
  website: 'Pages in a browser. Gets the tracking script.',
  mobile_app: 'An iOS or Android app that sends events.',
  backend_service: 'A server or job: requests, logs, metrics (OpenTelemetry or JSON).',
  database: 'A database’s logs and metrics.',
  other: 'Anything else that sends data.',
};

export const parseDomains = (text: string): string[] => text.split(/[\s,]+/).map((d) => d.trim()).filter(Boolean);

/** The fields of a new source: name, type and — for a website — the allowed domains. */
export function SourceFields({ types, name, type, domains, onName, onType, onDomains, autoFocus }: {
  types: SourceType[];
  name: string;
  type: SourceType;
  domains: string;
  onName: (v: string) => void;
  onType: (v: SourceType) => void;
  onDomains: (v: string) => void;
  autoFocus?: boolean;
}) {
  return (
    <>
      <label className="field">
        <span className="field__label">Source type</span>
        <select className="select" name="source-type" value={type} onChange={(e) => onType(e.target.value as SourceType)}>
          {types.map((t) => <option key={t} value={t}>{SOURCE_TYPE_WORD[t] ?? t}</option>)}
        </select>
        <span className="field__hint">{SOURCE_TYPE_HELP[type]}</span>
      </label>
      <label className="field">
        <span className="field__label">Source name</span>
        <input className="input" name="source-name" autoFocus={autoFocus} maxLength={80} placeholder={type === 'website' ? 'web' : type === 'mobile_app' ? 'android' : type === 'database' ? 'db' : 'api'} value={name} onChange={(e) => onName(e.target.value)} />
        <span className="field__hint">One part of the project that sends data: web, android, admin-service, db. It gets its own key.</span>
      </label>
      {type === 'website' && (
        <label className="field">
          <span className="field__label">Allowed domains (optional)</span>
          <input className="input input--mono" name="source-domains" spellCheck={false} autoCapitalize="off" placeholder="example.com, *.example.com" value={domains} onChange={(e) => onDomains(e.target.value)} />
          <span className="field__hint">Only pages on these domains are counted. Leave empty to accept any page for now.</span>
        </label>
      )}
    </>
  );
}

const NEW = '__new__';

/** First start, one screen: the admin, the first project and its first source. One request;
 *  nothing exists until it succeeds. Then the source's key and snippet, this one time. */
export function SetupScreen({ me }: { me: Me }) {
  const setup = me.setup;
  const min = setup.min_password || me.min_password;
  const existing = setup.existing_projects ?? [];
  const types: SourceType[] = setup.source_types?.length ? setup.source_types : ['website', 'mobile_app', 'backend_service', 'database', 'other'];
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [again, setAgain] = useState('');
  const [token, setToken] = useState('');
  // a migrated database already has projects: offer those first
  const [pick, setPick] = useState<string>(existing[0]?.slug ?? NEW);
  const [projectName, setProjectName] = useState('');
  const [slug, setSlug] = useState('');
  const [slugTouched, setSlugTouched] = useState(false);
  const [withSource, setWithSource] = useState(existing.length === 0);
  const [sourceName, setSourceName] = useState('');
  const [sourceType, setSourceType] = useState<SourceType>(types[0] ?? 'website');
  const [domains, setDomains] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<SetupResponse | null>(null);

  const isNew = pick === NEW;
  const projectSlug = slugTouched ? slug.trim() : slugOf(projectName);
  const emailOk = /^\S+@\S+\.\S+$/.test(email.trim());
  const youOk = emailOk && password.length >= min && again === password && (!setup.needs_token || token.trim() !== '');
  // on a server with data the project is optional; on a fresh one it is the point of the screen
  const wantsProject = isNew ? existing.length === 0 || projectName.trim() !== '' || withSource : true;
  const projectOk = !wantsProject || !isNew || (projectName.trim() !== '' && SLUG_OK.test(projectSlug));
  const sourceOk = !withSource || sourceName.trim() !== '';
  const ready = youOk && projectOk && sourceOk;

  const create = async () => {
    setBusy(true);
    setError(null);
    try {
      const picked = existing.find((p) => p.slug === pick);
      const project = !wantsProject ? undefined : isNew ? { name: projectName.trim(), slug: projectSlug } : { name: picked?.name ?? pick, slug: pick };
      const r = await postSetup({
        name: name.trim(),
        email: email.trim(),
        password,
        token: setup.needs_token ? token.trim() : undefined,
        project,
        source: project && withSource ? { name: sourceName.trim(), type: sourceType, domains: sourceType === 'website' ? parseDomains(domains) : undefined } : undefined,
      });
      if (r.key?.token && r.snippet && r.source) setDone(r);
      else await hardGo('/');
    } catch (err) {
      setError(errorMessage(err));
      setBusy(false);
    }
  };

  if (done && done.source && done.key && done.snippet) {
    return (
      <Card wide="xl" onSubmit={(e) => { e.preventDefault(); void hardGo('/'); }}>
        <h1 className="login__title">{done.project?.name ?? 'Featherstat'} is ready</h1>
        <p className="login__text">
          You are signed in as the admin. The source <b>{done.source.name}</b> ({(SOURCE_TYPE_WORD[done.source.type] ?? done.source.type).toLowerCase()}) has its own key: whatever is sent with it is filed under this project and source.
        </p>
        <KeyOnce token={done.key.token} snippet={done.snippet} sourceId={done.source.id} sourceName={done.source.name} type={done.source.type} domains={done.source.domains} />
        <p className="login__text login__text--dim">More sources (an app, a backend service, a database) and more projects are added on the Projects page.</p>
        <button type="submit" className="btn btn--primary login__go" autoFocus data-testid="setup-open">Open Featherstat</button>
      </Card>
    );
  }

  return (
    <Card wide="cols" onSubmit={(e: FormEvent) => { e.preventDefault(); if (ready && !busy) void create(); }}>
      <h1 className="login__title">Set up this server</h1>
      <p className="login__text">Nothing is shown and no data is accepted until this is done. One Featherstat server is for one team: you become its first <b>admin</b> and can invite the others afterwards.</p>
      <div className="setup__cols">
        <fieldset className="setup__set">
          <legend className="setup__legend"><b>1</b>You</legend>
          <label className="field">
            <span className="field__label">Your name</span>
            <input className="input" name="name" autoComplete="name" autoFocus value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          <label className="field">
            <span className="field__label">Email</span>
            <input className="input" type="email" name="email" autoComplete="username" required value={email} onChange={(e) => setEmail(e.target.value)} />
            <span className="field__hint">You sign in with this. No email is sent to it.</span>
          </label>
          <NewPassword min={min} password={password} again={again} onPassword={setPassword} onAgain={setAgain} />
          {setup.needs_token && (
            <label className="field">
              <span className="field__label">Setup token</span>
              <input className="input input--mono" name="setup-token" autoComplete="off" spellCheck={false} required value={token} onChange={(e) => setToken(e.target.value)} />
              <span className="field__hint">Printed in the server’s log when it starts. It is asked for because you are not on the server’s own machine.</span>
            </label>
          )}
        </fieldset>
        <div className="setup__col">
          <fieldset className="setup__set">
            <legend className="setup__legend"><b>2</b>{existing.length > 0 ? 'Project' : 'First project'}</legend>
            <p className="setup__text">A project is one product, such as a website with its apps and services.{existing.length > 0 ? ' This database already holds data: its projects are kept as they are.' : ''}</p>
            {existing.length > 0 && (
              <label className="field">
                <span className="field__label">Project</span>
                <select className="select" name="project" value={pick} onChange={(e) => setPick(e.target.value)}>
                  {existing.map((p) => <option key={p.id} value={p.slug}>{p.name}</option>)}
                  <option value={NEW}>A new project…</option>
                </select>
              </label>
            )}
            {isNew && (
              <>
                <label className="field">
                  <span className="field__label">Project name</span>
                  <input className="input" name="project-name" maxLength={80} placeholder="Acme" required={existing.length === 0} value={projectName} onChange={(e) => setProjectName(e.target.value)} />
                </label>
                <label className="field">
                  <span className="field__label">Slug</span>
                  <input className="input input--mono" name="project-slug" maxLength={64} spellCheck={false} autoCapitalize="off" placeholder="acme" value={projectSlug} onChange={(e) => { setSlugTouched(true); setSlug(e.target.value); }} />
                  <span className={`field__hint${projectSlug !== '' && !SLUG_OK.test(projectSlug) ? ' is-bad' : ''}`}>{SLUG_HINT}</span>
                </label>
              </>
            )}
          </fieldset>
          <fieldset className="setup__set">
            <legend className="setup__legend"><b>3</b>{existing.length > 0 ? 'A source' : 'First source'}</legend>
            {existing.length > 0 && (
              <label className="setup__check">
                <input type="checkbox" checked={withSource} onChange={(e) => setWithSource(e.target.checked)} />
                <span>Add a source with a key now</span>
              </label>
            )}
            {withSource ? (
              <SourceFields types={types} name={sourceName} type={sourceType} domains={domains} onName={setSourceName} onType={setSourceType} onDomains={setDomains} />
            ) : (
              <p className="setup__text">Sources and their keys can be added later on the Projects page.</p>
            )}
          </fieldset>
        </div>
      </div>
      {error && <p className="login__error" role="alert">{error}</p>}
      <div className="setup__foot">
        <button type="submit" className="btn btn--primary login__go" disabled={busy || !ready} data-testid="setup-go">
          {busy ? 'Setting up…' : withSource ? 'Create and show the key' : 'Create'}
        </button>
      </div>
    </Card>
  );
}
