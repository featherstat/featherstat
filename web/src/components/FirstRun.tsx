// First-run guidance: when the server holds no data yet, one clear next step instead of
// empty charts. The snippets carry this server's own address (lib/snippet.ts), as on Help.
import { useEffect, useRef, useState } from 'react';
import { Link } from 'react-router-dom';
import { getHealth } from '../api/client';
import { refreshCatalog } from '../lib/catalog';
import { usePoll, useSchema } from '../lib/hooks';
import { SERVER_ORIGIN, trackerSnippet, withOrigin } from '../lib/snippet';
import { useAuth, useCan } from '../store/auth';
import { useScope } from '../store/scope';
import { Icon } from './Icon';
import './FirstRun.css';

/** `key`: a source's ingest key, which decides project and source. Only a demo-mode server takes
 *  events without one; there the event names its project itself. */
export const testEventCurl = (key?: string): string => `curl -X POST ${SERVER_ORIGIN}/api/ingest/events \\${key ? `\n  -H 'authorization: Bearer ${key}' \\` : ''}
  -H 'content-type: application/json' \\
  -d '{"events":[{"name":"pageview",${key ? '' : '"site":"my-project",'}"path":"/hello","visitor":"me"}]}'`;

export function CopyBlock({ children, label }: { children: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    navigator.clipboard?.writeText(children).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => undefined,
    );
  };
  return (
    <div className="copyblock">
      <button type="button" className="copyblock__btn" onClick={copy} aria-label={label ? `Copy ${label}` : 'Copy to clipboard'}>
        <Icon name={copied ? 'check' : 'copy'} size={14} />
        {copied ? 'Copied' : 'Copy'}
      </button>
      <pre tabIndex={0}>{children}</pre>
    </div>
  );
}

export interface FirstRunProps {
  /** `product`: requests or metrics are arriving, but nothing from a website yet. */
  variant?: 'empty' | 'product';
}

/** Shown on Explore, Examples and Dashboards while there is nothing to chart. */
export function FirstRun({ variant = 'empty' }: FirstRunProps) {
  const { schema } = useSchema();
  const demo = useAuth((s) => !!s.me?.demo);
  const isAdmin = useCan('admin');
  // the snippet of a real website source when there is one: only its key is left to fill in
  const projects = useScope((s) => s.projects);
  const website = projects.flatMap((p) => p.sources).find((x) => x.type === 'website' && !x.removed_at);
  const { data } = usePoll((signal) => getHealth(signal), 5000);
  const events = data?.rows?.events ?? 0;
  const total = data ? Object.entries(data.rows ?? {}).filter(([k]) => k !== 'metrics').reduce((a, [, n]) => a + n, 0) : 0;
  const arrived = variant === 'empty' && total > 0;
  // As soon as new rows land, let every page that reads the catalog see them (this panel goes
  // away once the catalog holds what was missing).
  const seen = useRef<number | null>(null);
  useEffect(() => {
    if (!data || !schema) return;
    const now = variant === 'product' ? events : total;
    if (seen.current !== null && now > seen.current) void refreshCatalog(schema);
    else if (seen.current === null && variant === 'empty' && now > 0) void refreshCatalog(schema);
    seen.current = now;
  }, [data, schema, variant, events, total]);

  return (
    <section className="firstrun panel" aria-labelledby="firstrun-title" data-testid="firstrun">
      <div className="firstrun__head">
        <h2 id="firstrun-title" className="firstrun__title">
          {variant === 'product' ? 'No visitor data yet' : 'No data yet: send the first event'}
        </h2>
        <p className="firstrun__lead">
          {variant === 'product'
            ? 'Requests or metrics are arriving, but nothing from a website. Add the script below to see visitors, pages and traffic sources.'
            : 'Charts appear as soon as something arrives. The quickest way is the tracking script; a test event from a terminal works too.'}
        </p>
      </div>
      <ol className="firstrun__steps">
        <li>
          <h3>Add the script to your website</h3>
          {demo ? (
            <p>Paste it into the <code>&lt;head&gt;</code> of every page, then open your website. It sets no cookies.</p>
          ) : isAdmin ? (
            <p>Each source of a project has its own key, and the snippet carries it. The key was shown when the source was added. If you no longer have it, open <Link to="/projects">Projects</Link> and rotate the source’s key: you get a new key with the complete snippet. Paste it into the <code>&lt;head&gt;</code> of every page.</p>
          ) : (
            <p>Each source of a project has its own key, and the snippet carries it. Ask an admin for the snippet of your website (they find it on the Projects page), and paste it into the <code>&lt;head&gt;</code> of every page.</p>
          )}
          <CopyBlock label="the tracking script">{demo ? trackerSnippet('my-project', null) : website ? withOrigin(website.snippet_template) : trackerSnippet('my-project', '{KEY}')}</CopyBlock>
        </li>
        <li>
          <h3>Or send a test event now</h3>
          <p>{demo ? 'Run this in a terminal to see the first number appear.' : 'Run this in a terminal, with a source’s key in place of the placeholder, to see the first number appear.'}</p>
          <CopyBlock label="the test command">{testEventCurl(demo ? undefined : '{KEY}')}</CopyBlock>
        </li>
        {demo ? (
          <li>
            <h3>Or look around with example data</h3>
            <p>From the Featherstat folder, this fills the server with a made-up product and keeps it live:</p>
            <CopyBlock label="the example data command">node tools/simulate.mjs --backfill 6h</CopyBlock>
          </li>
        ) : (
          <li>
            <h3>Where the key comes from</h3>
            <p>A key belongs to one source, so it decides the project and the source of everything sent with it. Nothing is accepted without one. Backend services, apps and databases are sources too: add them on the Projects page.</p>
            {isAdmin && <p><Link className="btn" to="/projects"><Icon name="plus" size={14} /> Open Projects</Link></p>}
          </li>
        )}
      </ol>
      <p className={`firstrun__status${arrived ? ' is-on' : ''}`} role="status" aria-live="polite">
        <i aria-hidden="true" />
        {arrived ? 'Data is arriving: this page will fill in.' : data ? (variant === 'product' ? 'Waiting for the first page view… this checks every few seconds.' : 'Waiting for the first event… this checks every few seconds.') : 'Checking…'}
        <Link to="/help#start" className="firstrun__more">Full setup guide</Link>
      </p>
    </section>
  );
}
