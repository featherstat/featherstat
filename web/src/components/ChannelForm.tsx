// Add / edit a notification channel: a webhook, a Slack incoming webhook, or email.
import { useState, type FormEvent } from 'react';
import { createChannel, updateChannel } from '../api/client';
import type { Channel, ChannelInput, ChannelType } from '../api/types';
import { CHANNEL_WORD } from '../lib/alerts';
import { errorMessage } from '../lib/hooks';
import { Field, Modal, Segmented, Toggle } from './Overlay';
import { ErrorStrip } from './States';

const TYPES: { value: ChannelType; label: string }[] = [
  { value: 'slack', label: 'Slack' },
  { value: 'webhook', label: 'Webhook' },
  { value: 'email', label: 'Email' },
];

const ABOUT: Record<ChannelType, string> = {
  slack: 'Posts a formatted message to a Slack channel through an incoming webhook.',
  webhook: 'Sends a JSON POST to any URL: your own service, a chat tool, or an on-call system.',
  email: 'Sends a plain email through the mail server this Featherstat is set up with.',
};

export interface ChannelFormProps {
  channel?: Channel | null;
  smtpConfigured: boolean;
  onClose: () => void;
  onSaved: (c: Channel) => void;
}

export function ChannelForm({ channel, smtpConfigured, onClose, onSaved }: ChannelFormProps) {
  const [type, setType] = useState<ChannelType>(channel?.type ?? 'slack');
  const [name, setName] = useState(channel?.name ?? '');
  const [url, setUrl] = useState(channel?.url ?? '');
  const firstHeader = Object.entries(channel?.headers ?? {})[0];
  const [headerName, setHeaderName] = useState(firstHeader?.[0] ?? '');
  const [headerValue, setHeaderValue] = useState(firstHeader?.[1] ?? '');
  const [to, setTo] = useState((channel?.to ?? []).join(', '));
  const [enabled, setEnabled] = useState(channel?.enabled ?? true);
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [serverError, setServerError] = useState<string | null>(null);

  const errors: Record<string, string> = {};
  if (!name.trim()) errors.name = 'Give the channel a name.';
  if (type === 'email') {
    const list = to.split(/[,;\s]+/).filter(Boolean);
    if (!list.length) errors.to = 'Enter at least one address.';
    else if (list.some((a) => !/^[^@\s]+@[^@\s]+\.[^@\s]+$/.test(a))) errors.to = 'One of these is not an email address.';
  } else {
    const u = url.trim();
    // An unchanged, masked URL (it contains "…") is sent back as is: the server keeps the stored one.
    const unchanged = !!channel && u === channel.url;
    if (!u) errors.url = 'Paste the webhook URL.';
    else if (!unchanged && !/^https?:\/\/\S+$/.test(u)) errors.url = 'The URL must start with http:// or https://.';
    if (type === 'webhook' && headerValue.trim() && !headerName.trim()) errors.header = 'Name the header, e.g. Authorization.';
  }
  const invalid = Object.keys(errors).length > 0;
  const show = (k: string) => (touched ? errors[k] : undefined);

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    setTouched(true);
    if (invalid || busy) return;
    setBusy(true);
    setServerError(null);
    const body: ChannelInput = { name: name.trim(), type, enabled };
    if (type === 'email') body.to = to.split(/[,;\s]+/).filter(Boolean);
    else {
      body.url = url.trim();
      if (type === 'webhook') body.headers = headerName.trim() && headerValue.trim() ? { [headerName.trim()]: headerValue.trim() } : {};
    }
    try {
      onSaved(channel ? await updateChannel(channel.id, body) : await createChannel(body));
    } catch (err) {
      setServerError(errorMessage(err));
      setBusy(false);
    }
  };

  return (
    <Modal
      size="md"
      title={channel ? `Edit ${channel.name}` : 'New notification channel'}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="submit" form="channel-form" className="btn btn--primary" disabled={busy || (touched && invalid)}>
            {busy ? 'Saving…' : channel ? 'Save changes' : 'Add channel'}
          </button>
        </>
      }
    >
      <form id="channel-form" className="stack mf" onSubmit={(e) => void submit(e)} noValidate>
        {!channel && (
          <div className="field">
            <span className="field__label">Type</span>
            <Segmented ariaLabel="Channel type" value={type} onChange={setType} options={TYPES} />
          </div>
        )}
        <p className="field__hint al-about">{channel ? `${CHANNEL_WORD[type]} channel. ` : ''}{ABOUT[type]}</p>
        <Field label="Name">
          <input className={`input${show('name') ? ' mf__bad' : ''}`} autoFocus value={name} placeholder={type === 'email' ? 'On-call email' : type === 'slack' ? '#ops in Slack' : 'On-call webhook'} aria-invalid={!!show('name')} onChange={(e) => setName(e.target.value)} />
          {show('name') && <span className="mf__error" role="alert">{show('name')}</span>}
        </Field>

        {type !== 'email' && (
          <Field
            label={type === 'slack' ? 'Incoming webhook URL' : 'URL'}
            hint={show('url') ? undefined : channel ? 'Only the host is shown: the rest of the address is kept secret. Leave it as it is to keep the stored URL, or paste a new one.' : type === 'slack' ? 'In Slack: Apps → Incoming Webhooks → Add to a channel, then copy the URL here.' : 'Receives a JSON POST for every firing and resolved alert.'}
          >
            <input className={`input input--mono${show('url') ? ' mf__bad' : ''}`} type="text" inputMode="url" spellCheck={false} autoCapitalize="off" autoComplete="off" value={url} placeholder={type === 'slack' ? 'https://hooks.slack.com/services/…' : 'https://example.com/hooks/alerts'} aria-invalid={!!show('url')} onChange={(e) => { setUrl(e.target.value); setServerError(null); }} />
            {show('url') && <span className="mf__error" role="alert">{show('url')}</span>}
          </Field>
        )}

        {type === 'webhook' && (
          <div className="field">
            <span className="field__label">Request header (optional)</span>
            <div className="formrow al-header">
              <input className="input input--mono" aria-label="Header name" spellCheck={false} autoComplete="off" value={headerName} placeholder="Authorization" onChange={(e) => setHeaderName(e.target.value)} />
              <input className="input input--mono" aria-label="Header value" spellCheck={false} autoComplete="off" value={headerValue} placeholder="Bearer …" onChange={(e) => setHeaderValue(e.target.value)} />
            </div>
            {show('header') ? <span className="mf__error" role="alert">{show('header')}</span> : <span className="field__hint">Sent with every request, for receivers that need a token. The value is stored on the server and never shown again in full.</span>}
          </div>
        )}

        {type === 'email' && (
          <>
            <Field label="Send to" hint={show('to') ? undefined : 'One or more addresses, separated by commas.'}>
              <input className={`input${show('to') ? ' mf__bad' : ''}`} type="text" inputMode="email" spellCheck={false} autoCapitalize="off" value={to} placeholder="oncall@example.com, team@example.com" aria-invalid={!!show('to')} onChange={(e) => setTo(e.target.value)} />
              {show('to') && <span className="mf__error" role="alert">{show('to')}</span>}
            </Field>
            {!smtpConfigured && (
              <p className="al-warn" role="note">
                This server has no mail server set up yet, so email cannot be delivered. Start Featherstat with <code>FEATHERSTAT_SMTP_URL</code> (for example <code>smtps://user:password@smtp.example.com:465</code>) and <code>FEATHERSTAT_SMTP_FROM</code>, then use “Send test”.
              </p>
            )}
          </>
        )}

        <Toggle checked={enabled} onChange={setEnabled} label={enabled ? 'On: alerts are delivered here' : 'Off: kept, but nothing is sent'} />
        {serverError && <ErrorStrip message={serverError} />}
      </form>
    </Modal>
  );
}
