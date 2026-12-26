// Settings → Data protection (admins): what is replaced in incoming data before it is stored.
// The "Try it" box runs the settings as they are on screen, saved or not.
import { useEffect, useState } from 'react';
import { testScrub } from '../../api/client';
import type { ScrubRule, ScrubSettings } from '../../api/types';
import { Icon } from '../../components/Icon';
import { ErrorState, Loading } from '../../components/States';
import { errorMessage, useDebounced } from '../../lib/hooks';
import { Notice } from './bits';
import { ListEditor, SaveBar, ToggleRow, useServerSettings, type SettingsForm } from './serverSettings';

type Detector = 'email' | 'jwt' | 'token' | 'secret' | 'card' | 'ip';

const DETECTORS: { k: Detector; title: string; marker: string; text: string }[] = [
  { k: 'email', title: 'Email addresses', marker: '[email]', text: 'Anything shaped like name@domain.tld.' },
  { k: 'jwt', title: 'Sign-in tokens (JWT)', marker: '[jwt]', text: 'Three-part tokens that start with eyJ, as many sign-in systems issue.' },
  { k: 'token', title: 'API keys and credentials', marker: '[token]', text: 'Bearer and Basic credentials, API keys with a well-known prefix (sk_live_, ghp_, xoxb-, AKIA…), and private keys.' },
  { k: 'secret', title: 'Passwords and secrets by name', marker: '[redacted]', text: 'The value after a secret-looking name, such as password=…, api_key: … or ?token=… in an address.' },
  { k: 'card', title: 'Payment card numbers', marker: '[card]', text: '13 to 19 digits that start like a card number and pass the card checksum.' },
  { k: 'ip', title: 'IP addresses', marker: '[ip]', text: 'IPv4 and IPv6 addresses in logs, routes and properties. Off by default: in logs most addresses are your own machines, and the pattern also matches four-part version numbers. Visitor addresses from the tracker are never stored either way.' },
];

const SAMPLE = `user jane.doe@example.com signed in from 203.0.113.7
GET /reset?token=9f8a7b6c5d4e3f2a1b0c&page=2
Authorization: Bearer sk_live_51Hh2eXAMPLEkEy0123456789
card 4242 4242 4242 4242 declined, password=correct-horse-battery`;

const SAMPLE_JSON = `{"email": "jane.doe@example.com", "password": "hunter2", "plan": "pro"}`;

const keyOk = (s: string) => (/^[A-Za-z0-9_.-]{1,128}$/.test(s) ? null : 'Use letters, digits, _ . and - only.');

export default function ScrubSection() {
  const settings = useServerSettings();
  if (!settings.data) {
    return <section className="panel set__state">{settings.error ? <ErrorState message={settings.error} onRetry={settings.reload} /> : <Loading label="Loading settings" />}</section>;
  }
  const scrub = settings.form('scrub');
  const enabled = scrub.get('enabled');

  return (
    <div className="set-stack">
      {!enabled && (
        <Notice tone="warn"><b>Scrubbing is off.</b> Everything is stored exactly as it is sent, including passwords, tokens and card numbers that end up in logs or event properties.</Notice>
      )}
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Replaced before anything is stored</h3>
            <p className="set-text">
              Every row from every source passes through these checks before it is written to disk, shown in the live view or counted: log messages and attributes, event names, paths, UTM values and properties, user ids, request routes, metric tags, uptime addresses and errors. What a check finds is replaced by a fixed marker; the original text is not kept anywhere.
            </p>
          </div>
        </div>
        <div className="set-rows">
          <ToggleRow form={scrub} k="enabled" title="Scrub incoming data">
            The master switch. Off stores everything as sent.
          </ToggleRow>
          {DETECTORS.map((d) => (
            <ToggleRow key={d.k} form={scrub} k={d.k} disabled={!enabled} title={<>{d.title} <span className="set-marker">→ {d.marker}</span></>}>
              {d.text}
            </ToggleRow>
          ))}
          <ToggleRow form={scrub} k="hash_user_id" disabled={!enabled} title={<>Hash user ids that are email addresses <span className="set-marker">→ u-1a2b…</span></>}>
            If your product sends an email address (or something else a check above catches) as the user id, store a fixed code made from it instead. Each person keeps their own code, so counts per user still work. The code is not a secret: someone who has a list of addresses can test them against it.
          </ToggleRow>
        </div>
      </section>

      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">Keys that are dropped</h3>
            <p className="set-text">A property, log attribute or metric tag with one of these names is removed, name and value, at any depth. Upper and lower case are the same, and <code>-</code> counts as <code>_</code>.</p>
          </div>
          {scrub.changed('deny_keys') && <button type="button" className="btn btn--sm" onClick={() => scrub.reset('deny_keys')}>Reset to default</button>}
        </div>
        <div className="set-cardbody">
          <ListEditor label="Add a key to drop" placeholder="add a key, press Enter" values={scrub.get('deny_keys')} normalize={(s) => s.trim().toLowerCase()} validate={keyOk} onChange={(v) => scrub.set('deny_keys', v)} />
          <p className="set-dim">The default list has {scrub.def('deny_keys').length} names.</p>
          <h4 className="set-subtitle">Extra address parameters to hide</h4>
          <p className="set-text">The value of these query parameters becomes <code>[redacted]</code> wherever an address appears in a log line or a property. Common ones such as <code>token</code>, <code>key</code>, <code>code</code>, <code>password</code>, <code>secret</code> and <code>signature</code> are already covered. (Page addresses from the tracker keep only the path and the UTM parameters in any case.)</p>
          <ListEditor label="Add an address parameter" placeholder="add a parameter name, press Enter" values={scrub.get('url_params')} validate={keyOk} onChange={(v) => scrub.set('url_params', v)} />
        </div>
      </section>

      <Rules scrub={scrub} merged={settings.merged('scrub')} />

      <TryIt scrub={settings.merged('scrub')} unsaved={settings.dirty} />

      <SaveBar s={settings} note="New settings apply to data that arrives after you save; rows already stored are not rewritten." />
      <p className="set-dim set-foot">
        The checks do not recognise names, phone numbers, postal addresses or free text about a person: add a rule for the formats you have, or better, do not send them. Changes apply to data that arrives from then on. Rows already stored are not rewritten.
      </p>
    </div>
  );
}

function Rules({ scrub, merged }: { scrub: SettingsForm<'scrub'>; merged: ScrubSettings }) {
  const rules = scrub.get('rules');
  const [name, setName] = useState('');
  const [pattern, setPattern] = useState('');
  const [replacement, setReplacement] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const add = async () => {
    const rule: ScrubRule = { name: name.trim(), pattern, replacement: replacement === '' ? null : replacement };
    if (!/^[A-Za-z0-9_.-]{1,40}$/.test(rule.name)) return setError('Give the rule a short name of letters, digits, _ . or -. It becomes the marker, for example [phone].');
    if (rules.some((r) => r.name === rule.name)) return setError(`There is already a rule called “${rule.name}”.`);
    if (!rule.pattern) return setError('Enter a pattern.');
    if (rule.pattern.length > 1000) return setError('A pattern can be at most 1000 characters.');
    if (rules.length >= 50) return setError('There can be at most 50 rules.');
    setBusy(true);
    setError(null);
    try {
      // The server compiles the pattern (Rust regex syntax) and says what is wrong with it. Nothing is stored.
      await testScrub({ text: '', scrub: { ...merged, rules: [...rules, rule] } });
      scrub.set('rules', [...rules, rule]);
      setName('');
      setPattern('');
      setReplacement('');
    } catch (e) {
      setError(errorMessage(e).replace(/^scrub rule '[^']*':\s*/, 'The pattern is not valid: '));
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="panel set-card">
      <div className="set-card__head">
        <div>
          <h3 className="set-card__title">Your own rules</h3>
          <p className="set-text">
            A regular expression for a format only you know, such as an order reference or a national id number. Rules run after the built-in checks. A match becomes <code>[rule name]</code>, or the replacement you give (<code>$1</code> stands for the first group).
          </p>
        </div>
      </div>
      {rules.length > 0 && (
        <table className="list set-rules">
          <thead>
            <tr><th style={{ width: '18%' }}>Name</th><th>Pattern</th><th style={{ width: '22%' }}>Becomes</th><th style={{ width: 60 }} /></tr>
          </thead>
          <tbody>
            {rules.map((r) => (
              <tr key={r.name}>
                <td className="list__title">{r.name}</td>
                <td className="set-mono set-wrap">{r.pattern}</td>
                <td className="set-mono set-wrap">{r.replacement ?? `[${r.name}]`}</td>
                <td className="is-right"><button type="button" className="iconbtn" aria-label={`Remove rule ${r.name}`} title="Remove" onClick={() => scrub.set('rules', rules.filter((x) => x.name !== r.name))}><Icon name="trash" size={14} /></button></td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <form className="set-ruleform" onSubmit={(e) => { e.preventDefault(); if (!busy) void add(); }}>
        <label className="field">
          <span className="field__label">Name</span>
          <input className="input" value={name} maxLength={40} placeholder="phone" aria-label="Rule name" onChange={(e) => { setName(e.target.value); setError(null); }} />
        </label>
        <label className="field field--grow">
          <span className="field__label">Pattern</span>
          <input className="input input--mono" value={pattern} maxLength={1000} placeholder="\+?\d[\d -]{8,14}\d" spellCheck={false} autoCapitalize="off" aria-label="Rule pattern" onChange={(e) => { setPattern(e.target.value); setError(null); }} />
        </label>
        <label className="field">
          <span className="field__label">Replace with (optional)</span>
          <input className="input input--mono" value={replacement} maxLength={200} placeholder={name.trim() ? `[${name.trim()}]` : '[name]'} spellCheck={false} aria-label="Rule replacement" onChange={(e) => setReplacement(e.target.value)} />
        </label>
        <button type="submit" className="btn" disabled={busy || !name.trim() || !pattern}>{busy ? 'Checking…' : 'Add rule'}</button>
      </form>
      {error && <p className="set-error set-error--pad" role="alert">{error}</p>}
      <p className="set-dim set-cardfoot">Patterns use the Rust <code>regex</code> syntax (no look-around or back-references), must not match empty text, and are checked by the server when you add them. Up to 50 rules.</p>
    </section>
  );
}

function TryIt({ scrub, unsaved }: { scrub: ScrubSettings; unsaved: boolean }) {
  const [text, setText] = useState(SAMPLE);
  const [json, setJson] = useState(SAMPLE_JSON);
  const [out, setOut] = useState<{ text: string; json: string | null; changed: boolean } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const input = useDebounced(JSON.stringify({ text, json, scrub }), 350);

  useEffect(() => {
    const p = JSON.parse(input) as { text: string; json: string; scrub: ScrubSettings };
    let parsed: unknown;
    if (p.json.trim()) {
      try {
        parsed = JSON.parse(p.json);
      } catch {
        setError('The properties box is not valid JSON.');
        return;
      }
    }
    const ac = new AbortController();
    setBusy(true);
    testScrub({ text: p.text, json: parsed, scrub: p.scrub }, ac.signal).then(
      (r) => {
        setOut({
          text: r.text ?? '',
          json: r.json === undefined || r.json === null ? null : JSON.stringify(r.json, null, 1).replace(/\n\s*/g, ' '),
          changed: (r.text ?? '') !== p.text || JSON.stringify(r.json ?? null) !== JSON.stringify(parsed ?? null),
        });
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
  }, [input]);


  return (
    <section className="panel set-card">
      <div className="set-card__head">
        <div>
          <h3 className="set-card__title">Try it</h3>
          <p className="set-text">Type or paste something your systems might send. The right side shows what would be stored with the settings as they are on this page{unsaved ? <>, <b>including your unsaved changes</b></> : ''}. Nothing typed here is stored.</p>
        </div>
      </div>
      <div className="set-try">
        <div className="set-try__col">
          <label className="field">
            <span className="field__label">Text, such as a log line</span>
            <textarea className="input input--mono" rows={6} value={text} spellCheck={false} aria-label="Sample text" onChange={(e) => setText(e.target.value)} />
          </label>
          <label className="field">
            <span className="field__label">Properties or attributes (JSON, optional)</span>
            <textarea className="input input--mono" rows={3} value={json} spellCheck={false} aria-label="Sample properties as JSON" onChange={(e) => setJson(e.target.value)} />
          </label>
        </div>
        <div className="set-try__col" aria-live="polite">
          <div className="field">
            <span className="field__label">Stored as{busy ? ' …' : ''}</span>
            <pre className="set-pre set-try__out" data-testid="scrub-out">{out ? <Marked text={out.text} /> : ' '}</pre>
          </div>
          <div className="field">
            <span className="field__label">Properties stored as</span>
            <pre className="set-pre set-try__out set-try__out--short" data-testid="scrub-out-json">{out?.json ? <Marked text={out.json} /> : ' '}</pre>
          </div>
          {error ? <p className="set-error" role="alert">{error}</p> : out && <p className="set-dim">{out.changed ? 'Highlighted parts were replaced. Dropped keys are left out altogether.' : 'Nothing would be changed.'}</p>}
        </div>
      </div>
    </section>
  );
}

/** The scrubbed text with the built-in markers picked out. */
function Marked({ text }: { text: string }) {
  const parts = text.split(/(\[(?:email|jwt|token|redacted|card|ip|[A-Za-z0-9_.-]{1,40})\]|\bu-[0-9a-f]{16}\b)/g);
  return <>{parts.map((p, i) => (i % 2 === 1 ? <mark key={i} className="set-mark">{p}</mark> : p))}</>;
}
