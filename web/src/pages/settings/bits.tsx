// Small pieces the settings sections share.
import { useState, type ReactNode } from 'react';
import { Icon } from '../../components/Icon';
import { Modal } from '../../components/Overlay';
import { errorMessage } from '../../lib/hooks';

/** "Chrome on macOS" from a User-Agent header — enough to tell your own devices apart. */
export function describeAgent(ua: string): string {
  if (!ua) return 'Unknown device';
  const browser =
    /Edg\//.test(ua) ? 'Edge'
    : /OPR\/|Opera/.test(ua) ? 'Opera'
    : /Firefox\//.test(ua) ? 'Firefox'
    : /Chrome\//.test(ua) ? 'Chrome'
    : /Safari\//.test(ua) ? 'Safari'
    : /curl\//i.test(ua) ? 'curl'
    : /python/i.test(ua) ? 'Python'
    : null;
  const os =
    /iPhone|iPad|iPod/.test(ua) ? 'iOS'
    : /Android/.test(ua) ? 'Android'
    : /Mac OS X|Macintosh/.test(ua) ? 'macOS'
    : /Windows/.test(ua) ? 'Windows'
    : /Linux|X11/.test(ua) ? 'Linux'
    : null;
  if (browser && os) return `${browser} on ${os}`;
  return browser ?? os ?? (ua.length > 40 ? `${ua.slice(0, 40)}…` : ua);
}

/** A warning or information strip above a section. */
export function Notice({ tone = 'info', icon, children }: { tone?: 'info' | 'warn' | 'good'; icon?: string; children: ReactNode }) {
  return (
    <div className={`set-note set-note--${tone}`} role={tone === 'warn' ? 'alert' : 'note'}>
      <Icon name={icon ?? (tone === 'warn' ? 'alert' : tone === 'good' ? 'check' : 'help')} size={15} />
      <div className="set-note__text">{children}</div>
    </div>
  );
}

/** "Are you sure?" for something that cannot be undone. Shows the server's refusal in place. */
export function Confirm({ title, children, action, danger = true, run, onClose, onDone }: {
  title: string;
  children: ReactNode;
  action: string;
  danger?: boolean;
  run: () => Promise<unknown>;
  onClose: () => void;
  onDone: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      await run();
      onDone();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={title}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className={`btn ${danger ? 'btn--danger' : 'btn--primary'}`} disabled={busy} onClick={() => void go()}>{busy ? 'Working…' : action}</button>
        </>
      }
    >
      <div className="set-confirm">{children}</div>
      {error && <p className="set-error" role="alert">{error}</p>}
    </Modal>
  );
}

/** A secret shown once, with a copy button. */
export function CopyBox({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    try {
      await navigator.clipboard.writeText(value);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 2000);
    } catch {
      /* no clipboard permission: the text is selectable */
    }
  };
  return (
    <div className="set-copy">
      <code className="set-copy__value" aria-label={label}>{value}</code>
      <button type="button" className="btn btn--sm" onClick={() => void copy()}><Icon name={copied ? 'check' : 'copy'} size={13} /> {copied ? 'Copied' : 'Copy'}</button>
    </div>
  );
}

/** A password nobody has to think up: 20 characters from an unambiguous alphabet. */
export function randomPassword(): string {
  const alphabet = 'abcdefghjkmnpqrstuvwxyzABCDEFGHJKLMNPQRSTUVWXYZ23456789';
  const bytes = new Uint8Array(20);
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => alphabet[b % alphabet.length]).join('');
}
