// Projects and sources in the shell and in forms (docs/PROJECTS.md): the picker in the top
// bar, the pin of a dashboard, the selects of the edit forms, a UUID with copy, and the
// panel that shows a new key the one time it can be shown.
import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import { getSource } from '../api/client';
import type { Project, SourceType } from '../api/types';
import { withOrigin } from '../lib/snippet';
import { useCan } from '../store/auth';
import { findProject, findSource, sourceTypeWord, useScope } from '../store/scope';
import { CopyBlock } from './FirstRun';
import { Icon } from './Icon';
import { Popover } from './Overlay';
import './projects.css';

// ------------------------------------------------------------------ top bar

/** Top bar: which project the numbers are about, and — once one is chosen — which source of it. */
export function ScopePicker() {
  const projects = useScope((s) => s.projects);
  const chosenProject = useScope((s) => s.project);
  const chosenSource = useScope((s) => s.source);
  const pin = useScope((s) => s.pin);
  const choose = useScope((s) => s.choose);
  const isAdmin = useCan('admin');
  const navigate = useNavigate();

  const slug = pin ? pin.project : chosenProject;
  const sourceSlug = pin ? pin.source : chosenSource;
  const project = projects.find((p) => p.slug === slug) ?? null;
  const source = project?.sources.find((s) => s.slug === sourceSlug) ?? null;
  const isId = (v: string) => /^[0-9a-f]{8}-[0-9a-f]{4}-/i.test(v);
  const projectLabel = project ? project.name : slug ? (isId(slug) ? 'A removed project' : slug) : 'All projects';

  return (
    <span className="scope" data-testid="scope" data-project={slug ?? ''} data-source={sourceSlug ?? ''}>
      <Popover
        className="menu scopemenu"
        trigger={({ toggle, open }) => (
          <button
            type="button"
            className={`scopepick${open ? ' is-open' : ''}${pin ? ' scopepick--pinned' : ''}${slug ? '' : ' scopepick--all'}`}
            onClick={() => {
              // someone else may have added a project since this page was loaded
              if (!open) void useScope.getState().load();
              toggle();
            }}
            aria-haspopup="menu"
            aria-expanded={open}
            aria-label={pin ? `Project: ${projectLabel}. This dashboard is pinned to it` : `Project: ${projectLabel}. Choose a project`}
            title={pin ? `This dashboard is pinned to ${projectLabel}` : 'Choose a project'}
            data-testid="project-picker"
          >
            <Icon name={pin ? 'lock' : 'project'} size={14} />
            <span className="scopepick__name">{projectLabel}</span>
            <Icon name="chevron" size={12} />
          </button>
        )}
      >
        {(close) => (
          <div role="menu" aria-label="Projects">
            {pin ? (
              <>
                <div className="scopemenu__label">Pinned dashboard</div>
                <p className="scopemenu__note">
                  This dashboard always shows <b>{projectLabel}</b>{source ? <>, source <b>{source.name}</b></> : pin.source ? <>, one source</> : null}. Its pin is changed in the dashboard’s own settings (Edit).
                </p>
                <p className="scopemenu__note">
                  Other pages show {chosenProject ? <b>{projects.find((p) => p.slug === chosenProject)?.name ?? chosenProject}</b> : <b>all projects</b>}, as chosen before.
                </p>
              </>
            ) : (
              <>
                <div className="scopemenu__label">Show data of</div>
                <ScopeItem current={!slug} name="All projects" onSelect={() => { choose(null); close(); }} />
                {projects.map((p) => (
                  <ScopeItem key={p.id} current={p.slug === slug} name={p.name} slug={p.slug !== p.name.toLowerCase() ? p.slug : undefined} onSelect={() => { choose(p.slug); close(); }} />
                ))}
                {projects.length === 0 && <p className="scopemenu__note">There is no project yet.</p>}
              </>
            )}
            <button type="button" role="menuitem" className="menu__item menu__item--divider" onClick={() => { close(); navigate('/projects'); }}>
              <Icon name="settings" size={14} /><span>{isAdmin ? 'Manage projects and sources' : 'Projects and sources'}</span>
            </button>
          </div>
        )}
      </Popover>
      {project && !pin && (
        <Popover
          className="menu scopemenu"
          trigger={({ toggle, open }) => (
            <button
              type="button"
              className={`scopepick scopepick--source${open ? ' is-open' : ''}${source ? '' : ' scopepick--all'}`}
              onClick={toggle}
              aria-haspopup="menu"
              aria-expanded={open}
              aria-label={`Source: ${source ? source.name : 'All sources'}. Choose a source of ${project.name}`}
              title={`Choose a source of ${project.name}`}
              data-testid="source-picker"
            >
              <span className="scopepick__name">{source ? source.name : 'All sources'}</span>
              <Icon name="chevron" size={12} />
            </button>
          )}
        >
          {(close) => (
            <div role="menu" aria-label={`Sources of ${project.name}`}>
              <div className="scopemenu__label">Sources of {project.name}</div>
              <ScopeItem current={!source} name="All sources" onSelect={() => { choose(project.slug, null); close(); }} />
              {project.sources.map((s) => (
                <ScopeItem key={s.id} current={s.slug === source?.slug} name={s.name} slug={sourceTypeWord(s.type)} onSelect={() => { choose(project.slug, s.slug); close(); }} />
              ))}
              {project.sources.length === 0 && <p className="scopemenu__note">This project has no source yet.</p>}
            </div>
          )}
        </Popover>
      )}
      {pin && (source || pin.source) && (
        <span className="scopepick scopepick--source scopepick--pinned" title="This dashboard is pinned to this source" data-testid="source-pinned">
          <span className="scopepick__name">{source ? source.name : isId(pin.source ?? '') ? 'A removed source' : pin.source}</span>
        </span>
      )}
    </span>
  );
}

function ScopeItem({ current, name, slug, onSelect }: { current: boolean; name: string; slug?: string; onSelect: () => void }) {
  return (
    <button type="button" role="menuitemradio" aria-checked={current} className={`menu__item scopemenu__item${current ? ' is-current' : ''}`} onClick={onSelect}>
      <span className="scopemenu__check" aria-hidden="true">{current && <Icon name="check" size={13} />}</span>
      <span className="scopemenu__name">{name}</span>
      {slug && <span className="scopemenu__slug">{slug}</span>}
    </button>
  );
}

/** Demo mode (`serve --demo`): no sign-in, this computer only. */
export function DemoPill() {
  return (
    <span className="demopill" data-testid="demopill" title="This server runs in demo mode (serve --demo): it is open to anyone using this computer and takes events without a key. Restart it without --demo to set up sign-in.">
      Demo mode
    </span>
  );
}

// --------------------------------------------------------------- form fields

/** Two selects for a form: a project (or all / none), and — when one is chosen and `withSource` —
 *  a source of it. Values are UUIDs, which is what the server stores and returns. A value that
 *  is not in the list (a removed project) stays selectable, so saving does not silently drop it. */
export function ScopeFields({ project, source, onChange, withSource = true, allLabel = 'All projects', projectLabel = 'Project', hint, disabled }: {
  project: string | null;
  source?: string | null;
  onChange: (project: string | null, source: string | null) => void;
  withSource?: boolean;
  allLabel?: string;
  projectLabel?: string;
  hint?: string;
  disabled?: boolean;
}) {
  const projects = useScope((s) => s.projects);
  const p = findProject(projects, project);
  const s = findSource(p, source);
  const pValue = p ? p.id : (project ?? '');
  const sValue = s ? s.id : (source ?? '');
  return (
    <div className="scopefields">
      <label className="field">
        <span className="field__label">{projectLabel}</span>
        <select className="select" value={pValue} disabled={disabled} onChange={(e) => onChange(e.target.value || null, null)} data-testid="form-project">
          <option value="">{allLabel}</option>
          {projects.map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
          {project && !p && <option value={project}>A removed project</option>}
        </select>
        {hint && <span className="field__hint">{hint}</span>}
      </label>
      {withSource && (p || source) && (
        <label className="field">
          <span className="field__label">Source</span>
          <select className="select" value={sValue} disabled={disabled || !p} onChange={(e) => onChange(pValue || null, e.target.value || null)} data-testid="form-source">
            <option value="">All sources</option>
            {(p?.sources ?? []).map((x) => <option key={x.id} value={x.id}>{x.name}</option>)}
            {source && !s && <option value={source}>A removed source</option>}
          </select>
        </label>
      )}
    </div>
  );
}

/** A small tag naming a project (and source) by UUID or slug. Nothing when `project` is empty. */
export function ProjectTag({ project, source, title }: { project: string | null | undefined; source?: string | null; title?: string }) {
  const projects = useScope((s) => s.projects);
  const loaded = useScope((s) => s.loaded);
  if (!project) return null;
  const p = findProject(projects, project);
  const s = findSource(p, source);
  if (!p) {
    // a slug reads fine as it is; a UUID that is not in the list is a removed project
    const looksLikeId = /^[0-9a-f]{8}-[0-9a-f]{4}-/i.test(project);
    if (!loaded) return null;
    return <span className={`ptag${looksLikeId ? ' ptag--gone' : ''}`} title={looksLikeId ? 'This project was removed' : title}>{looksLikeId ? 'Removed project' : project}</span>;
  }
  return (
    <span className="ptag" title={title ?? (s ? `Project ${p.name}, source ${s.name}` : `Project ${p.name}`)} data-testid="ptag">
      {p.name}{s ? ` · ${s.name}` : ''}
    </span>
  );
}

// ------------------------------------------------------------------- pieces

/** A UUID shown small; a click copies it. */
export function Uuid({ id, what }: { id: string; what: string }) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    navigator.clipboard?.writeText(id).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => undefined,
    );
  };
  return (
    <button type="button" className="uuid" onClick={copy} title={`The ${what}’s id, for the API and the command line. Click to copy.`} aria-label={`Copy the ${what} id ${id}`}>
      <span className="uuid__text">{copied ? 'Copied' : id}</span>
      <Icon name={copied ? 'check' : 'copy'} size={11} />
    </button>
  );
}

const SNIPPET_INTRO: Record<SourceType, string> = {
  website: 'Paste this into the <head> of every page. It sets no cookies.',
  mobile_app: 'Send events from the app with this key. A first test from a terminal:',
  backend_service: 'Point an OpenTelemetry exporter at this server with these settings, or send JSON:',
  database: 'Point an OpenTelemetry collector at this server with these settings, or send JSON:',
  other: 'Send data with this key. A first test from a terminal:',
};

/** A new key, the one time it can be shown: the key and the ready-to-paste snippet, each with a
 *  copy button, and a check that turns green when the first data arrives with it. */
export function KeyOnce({ token, snippet, sourceId, sourceName, type, domains, rotated }: {
  token: string;
  snippet: string;
  sourceId: string;
  sourceName: string;
  type: SourceType | string;
  domains?: string[];
  /** The source's earlier keys stopped working. */
  rotated?: boolean;
}) {
  const [copied, setCopied] = useState(false);
  const copy = () => {
    navigator.clipboard?.writeText(token).then(
      () => {
        setCopied(true);
        window.setTimeout(() => setCopied(false), 1500);
      },
      () => undefined,
    );
  };
  return (
    <div className="keyonce" data-testid="keyonce">
      <div className="keyonce__head"><Icon name="key" size={15} /> Copy this key now</div>
      <p className="keyonce__once">
        This is the only time the full key is shown. Featherstat keeps only a fingerprint of it, so it cannot be shown again. If it gets lost, rotate the key to get a new one.
        {rotated ? ' The keys this source had before have stopped working.' : ''}
      </p>
      <div className="keyonce__label">Key of {sourceName}</div>
      <div className="keyonce__key">
        <code data-testid="keyonce-token">{token}</code>
        <button type="button" className="btn btn--sm" onClick={copy}><Icon name={copied ? 'check' : 'copy'} size={13} /> {copied ? 'Copied' : 'Copy key'}</button>
      </div>
      <div className="keyonce__label">{SNIPPET_INTRO[type as SourceType] ?? SNIPPET_INTRO.other}</div>
      <CopyBlock label="the snippet">{withOrigin(snippet)}</CopyBlock>
      {type === 'website' && domains && domains.length > 0 && <p className="keyonce__once">Only pages on {domains.join(', ')} are counted for this source.</p>}
      <FirstEventWait sourceId={sourceId} />
    </div>
  );
}

/** Asks every few seconds whether the source's key has been used. */
function FirstEventWait({ sourceId }: { sourceId: string }) {
  const [state, setState] = useState<'waiting' | 'arrived' | 'unknown'>('waiting');
  useEffect(() => {
    let alive = true;
    let timer: number | null = null;
    let failures = 0;
    const ask = () => {
      getSource(sourceId).then(
        (s) => {
          if (!alive) return;
          if (s.last_used) setState('arrived');
          else timer = window.setTimeout(ask, 3000);
        },
        () => {
          if (!alive) return;
          failures += 1;
          if (failures >= 3) setState('unknown');
          else timer = window.setTimeout(ask, 3000);
        },
      );
    };
    timer = window.setTimeout(ask, 1500);
    return () => {
      alive = false;
      if (timer !== null) clearTimeout(timer);
    };
  }, [sourceId]);
  if (state === 'unknown') return null;
  return (
    <p className={`keywait${state === 'arrived' ? ' is-on' : ''}`} role="status" aria-live="polite" data-testid="keywait" data-state={state}>
      <i aria-hidden="true" />
      {state === 'arrived' ? 'The first data has arrived with this key.' : 'Waiting for the first data with this key… this checks every few seconds.'}
    </p>
  );
}

export type { Project };
