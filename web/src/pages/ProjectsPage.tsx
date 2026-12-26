// Projects: each product with the sources that send its data (docs/PROJECTS.md). Everyone
// signed in can read this page; only admins see the controls that change anything. A key is
// shown once — when a source is made or its key is rotated — with the snippet to paste.
import { useEffect, useState } from 'react';
import { useNavigate } from 'react-router-dom';
import {
  createProject, createSource, listProjects, removeProject, removeSource, renameProject, restoreProject, restoreSource, rotateSourceKey, updateSource,
} from '../api/client';
import type { Project, Source, SourceType } from '../api/types';
import { parseDomains, SLUG_HINT, SLUG_OK, slugOf, SourceFields } from '../components/AuthScreens';
import { Icon } from '../components/Icon';
import { Menu, Modal } from '../components/Overlay';
import { KeyOnce, Uuid } from '../components/ProjectBits';
import { ErrorState, Loading } from '../components/States';
import { formatAgo, formatDateTime } from '../lib/format';
import { errorMessage, usePoll } from '../lib/hooks';
import { withOrigin } from '../lib/snippet';
import { useAuth, useCan } from '../store/auth';
import { sourceTypeWord, useScope } from '../store/scope';
import { Confirm, Notice } from './settings/bits';
import './SettingsPage.css';
import './ProjectsPage.css';

/** A key that was just made, with what is needed to show it. */
interface Fresh {
  source: Source;
  token: string;
  snippet: string;
  rotated: boolean;
}

type Ask =
  | { kind: 'new-project' }
  | { kind: 'rename'; project: Project }
  | { kind: 'remove-project'; project: Project }
  | { kind: 'new-source'; project: Project }
  | { kind: 'edit-source'; project: Project; source: Source }
  | { kind: 'rotate'; project: Project; source: Source }
  | { kind: 'remove-source'; project: Project; source: Source }
  | { kind: 'snippet'; project: Project; source: Source };

export default function ProjectsPage() {
  const isAdmin = useCan('admin');
  const demo = useAuth((s) => !!s.me?.demo);
  const [showRemoved, setShowRemoved] = useState(false);
  const list = usePoll((signal) => listProjects(showRemoved, signal), 15_000, [showRemoved]);
  const [ask, setAsk] = useState<Ask | null>(null);
  const [fresh, setFresh] = useState<Fresh | null>(null);
  const [error, setError] = useState<string | null>(null);
  const navigate = useNavigate();
  const choose = useScope((s) => s.choose);

  /** After any change: this list, and the picker in the top bar. */
  const changed = () => {
    list.reload();
    void useScope.getState().load();
  };
  const restore = async (run: () => Promise<unknown>) => {
    setError(null);
    try {
      await run();
      changed();
    } catch (e) {
      setError(errorMessage(e));
    }
  };

  if (!list.data) {
    return <div className="page page--projects">{list.error ? <ErrorState message={list.error} onRetry={list.reload} /> : <Loading label="Loading projects" />}</div>;
  }
  const projects = list.data.projects;
  const types = list.data.source_types;
  const live = projects.filter((p) => !p.removed_at);

  return (
    <div className="page page--projects" data-testid="projects-page">
      <header className="page__head">
        <div>
          <h1 className="page__title">Projects</h1>
          <p className="page__sub">A project is one product. Its sources are the parts that send data: a website, an app, a backend service, a database. Each source has its own key.</p>
        </div>
        <div className="page__actions proj-head__actions">
          <label className="proj-removedtoggle">
            <input type="checkbox" checked={showRemoved} onChange={(e) => setShowRemoved(e.target.checked)} />
            Show removed
          </label>
          {isAdmin && <button type="button" className="btn btn--primary" onClick={() => setAsk({ kind: 'new-project' })} data-testid="add-project"><Icon name="plus" size={14} /> Add project</button>}
        </div>
      </header>

      <div className="set-stack">
        {demo && (
          <Notice tone="warn">
            <b>Demo mode: data is accepted without a key.</b> Projects and sources appear here by themselves when a sender names them. On a server set up normally, nothing is accepted without a source’s key.
          </Notice>
        )}
        {error && <p className="set-error" role="alert">{error}</p>}
        {projects.length === 0 && (
          <section className="panel proj__empty">
            {isAdmin ? 'There is no project yet. Add one, then add a source to get a key and a snippet.' : 'There is no project yet. An admin can add one.'}
          </section>
        )}
        {projects.map((p) => {
          const removed = !!p.removed_at;
          const sources = p.sources;
          return (
            <section key={p.id} className={`panel proj${removed ? ' proj--removed' : ''}`} data-testid="project-card" data-slug={p.slug}>
              <div className="proj__head">
                <div className="proj__id">
                  <div className="proj__titleline">
                    <h2 className="proj__name">{p.name}</h2>
                    <span className="proj__slug" title="The slug: what every stored row carries (the field Project). It cannot be changed.">{p.slug}</span>
                    {removed && <span className="tag tag--static" title={`Removed ${formatDateTime(p.removed_at!)}. It accepts no data; what is stored is kept and can still be read.`}>Removed</span>}
                  </div>
                  <div className="proj__meta">
                    <span>{sources.filter((s) => !s.removed_at).length} {sources.filter((s) => !s.removed_at).length === 1 ? 'source' : 'sources'}</span>
                    <span title={formatDateTime(p.created_at)}>added {formatAgo(p.created_at)}</span>
                    <Uuid id={p.id} what="project" />
                  </div>
                </div>
                <div className="proj__actions">
                  {!removed && <button type="button" className="btn btn--sm" onClick={() => { choose(p.slug); navigate('/dashboards'); }}>Show its data</button>}
                  {isAdmin && !removed && (
                    <>
                      <button type="button" className="btn btn--sm" onClick={() => setAsk({ kind: 'new-source', project: p })} data-testid="add-source"><Icon name="plus" size={13} /> Add source</button>
                      <button type="button" className="btn btn--sm" onClick={() => setAsk({ kind: 'rename', project: p })} data-testid="rename-project">Rename</button>
                      <button type="button" className="btn btn--sm" onClick={() => setAsk({ kind: 'remove-project', project: p })} data-testid="remove-project">Remove</button>
                    </>
                  )}
                  {isAdmin && removed && <button type="button" className="btn btn--sm" onClick={() => void restore(() => restoreProject(p.id))} data-testid="restore-project">Restore</button>}
                </div>
              </div>
              {sources.length === 0 ? (
                <p className="proj__empty">{isAdmin && !removed ? 'No source yet. Add one to get a key and the snippet to paste.' : 'No source yet.'}</p>
              ) : (
                <table className="list proj__sources">
                  <thead>
                    <tr>
                      <th style={{ width: '24%' }}>Source</th>
                      <th style={{ width: 130 }}>Type</th>
                      <th>Allowed domains</th>
                      <th style={{ width: 150 }}>Key</th>
                      <th style={{ width: 190 }}>Data</th>
                      <th style={{ width: isAdmin ? 150 : 40 }} />
                    </tr>
                  </thead>
                  <tbody>
                    {sources.map((s) => (
                      <SourceRow
                        key={s.id}
                        s={s}
                        admin={isAdmin}
                        projectRemoved={removed}
                        onAsk={(kind) => setAsk({ kind, project: p, source: s })}
                        onRestore={() => void restore(() => restoreSource(s.id))}
                      />
                    ))}
                  </tbody>
                </table>
              )}
            </section>
          );
        })}

        <section className="panel panel--pad set-card proj-move">
          <h3 className="set-card__title">Moving a project to another server</h3>
          <p className="set-text">
            A project can be taken out of this Featherstat and put into another one, for example when a product gets a new owner who runs their own server. This is done on the command line, with both servers stopped. There is no button for it here.
          </p>
          <pre>{`# old server (stopped)
featherstat --db data/featherstat.duckdb project export <project> --out /tmp/project-export

# new server (stopped)
featherstat --db data/featherstat.duckdb project import /tmp/project-export [--as <new-slug>]`}</pre>
          <ul>
            <li>The export is a directory of Parquet and JSON files: the project’s rows, sources, pinned dashboards, alert rules and monitors. No accounts, no other project.</li>
            <li>Keys travel as fingerprints, so the deployed website and apps keep working once they point at the new address. Rotate them there if the old owner should no longer be able to send.</li>
            <li>The project keeps its id. If its slug is taken on the new server, <code>--as</code> gives it another one.</li>
          </ul>
          <p className="set-dim">The full description is in <code>docs/PROJECTS.md</code>, “Moving a project to another server”. <code>&lt;project&gt;</code> is the slug or the id shown above{live[0] ? <>, for example <code>{live[0].slug}</code></> : null}.</p>
        </section>
      </div>

      {ask?.kind === 'new-project' && <ProjectForm project={null} onClose={() => setAsk(null)} onSaved={(p) => { changed(); setAsk({ kind: 'new-source', project: p }); }} />}
      {ask?.kind === 'rename' && <ProjectForm project={ask.project} onClose={() => setAsk(null)} onSaved={() => { changed(); setAsk(null); }} />}
      {ask?.kind === 'new-source' && (
        <SourceForm
          project={ask.project}
          source={null}
          types={types}
          onClose={() => setAsk(null)}
          onSaved={changed}
          onCreated={(f) => { changed(); setAsk(null); setFresh(f); }}
        />
      )}
      {ask?.kind === 'edit-source' && <SourceForm project={ask.project} source={ask.source} types={types} onClose={() => setAsk(null)} onSaved={() => { changed(); setAsk(null); }} onCreated={() => undefined} />}
      {ask?.kind === 'snippet' && <SnippetDialog source={ask.source} admin={isAdmin} onClose={() => setAsk(null)} onRotate={() => setAsk({ kind: 'rotate', project: ask.project, source: ask.source })} />}
      {ask?.kind === 'rotate' && (
        <RotateDialog source={ask.source} onClose={() => setAsk(null)} onDone={(f) => { changed(); setAsk(null); setFresh(f); }} />
      )}
      {ask?.kind === 'remove-source' && (
        <Confirm title={`Remove the source “${ask.source.name}”?`} action="Remove source" run={() => removeSource(ask.source.id)} onClose={() => setAsk(null)} onDone={() => { changed(); setAsk(null); }}>
          <p><b>{ask.source.name}</b> of {ask.project.name} stops accepting data at once: its key is refused from now on.</p>
          <p>Nothing that is stored is deleted, and it can still be read. The source can be restored later (Show removed).</p>
        </Confirm>
      )}
      {ask?.kind === 'remove-project' && (
        <Confirm title={`Remove the project “${ask.project.name}”?`} action="Remove project" run={() => removeProject(ask.project.id)} onClose={() => setAsk(null)} onDone={() => { changed(); setAsk(null); }}>
          <p><b>{ask.project.name}</b> stops accepting data at once: every key of its sources is refused. It leaves the project picker.</p>
          <p>Nothing that is stored is deleted. The project can be restored later (Show removed). To delete data, use Settings → Retention or Privacy requests.</p>
        </Confirm>
      )}
      {fresh && (
        <Modal
          title={fresh.rotated ? `New key for ${fresh.source.name}` : `Source “${fresh.source.name}” added`}
          onClose={() => setFresh(null)}
          size="lg"
          footer={<button type="button" className="btn btn--primary" onClick={() => setFresh(null)} data-testid="key-done">I have copied it</button>}
        >
          <KeyOnce token={fresh.token} snippet={fresh.snippet} sourceId={fresh.source.id} sourceName={fresh.source.name} type={fresh.source.type} domains={fresh.source.domains} rotated={fresh.rotated} />
        </Modal>
      )}
    </div>
  );
}

function SourceRow({ s, admin, projectRemoved, onAsk, onRestore }: {
  s: Source;
  admin: boolean;
  projectRemoved: boolean;
  onAsk: (kind: 'edit-source' | 'rotate' | 'remove-source' | 'snippet') => void;
  onRestore: () => void;
}) {
  const removed = !!s.removed_at;
  const state = removed
    ? { cls: '', text: 'Removed: accepts no data', title: `Removed ${formatDateTime(s.removed_at!)}` }
    : s.last_used
      ? { cls: ' is-live', text: `Last data ${formatAgo(s.last_used)}`, title: `A key of this source was last used ${formatDateTime(s.last_used)}` }
      : s.active_keys > 0
        ? { cls: ' is-wait', text: 'Waiting for the first data', title: 'Nothing has been sent with this source’s key yet' }
        : { cls: '', text: 'No key', title: 'This source was put on record by a sender without a source key. Rotate the key to give it one.' };
  return (
    <tr className={removed ? 'is-removed' : undefined} data-testid="source-row" data-slug={s.slug}>
      <td>
        <span className="list__title">{s.name}</span>
        <span className="list__desc set-mono" title="The slug: what stored rows carry in the field Source. It cannot be changed.">{s.slug}</span>
        <Uuid id={s.id} what="source" />
      </td>
      <td>{sourceTypeWord(s.type)}</td>
      <td>
        {s.type !== 'website' ? <span className="set-dim">–</span> : s.domains.length === 0 ? <span className="set-dim">Any page</span> : (
          <span className="list__tags">{s.domains.map((d) => <span className="chip" key={d}>{d}</span>)}</span>
        )}
      </td>
      <td>
        {s.key_prefixes.length === 0 ? <span className="set-dim">None</span> : s.key_prefixes.map((k) => <span className="proj__prefix" key={k} title="The first characters of the key, to tell keys apart. The full key is shown only when it is made.">{k}…</span>)}
      </td>
      <td><span className={`proj__state${state.cls}`} title={state.title}><i aria-hidden="true" />{state.text}</span></td>
      <td className="is-right">
        {removed ? (
          admin && !projectRemoved && <button type="button" className="btn btn--sm" onClick={onRestore} data-testid="restore-source">Restore</button>
        ) : admin && !projectRemoved ? (
          <span className="set-card__actions set-card__actions--end">
            <button type="button" className="btn btn--sm" onClick={() => onAsk('rotate')} data-testid="rotate-key">Rotate key</button>
            <Menu
              trigger={({ toggle, open }) => (
                <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={toggle} aria-label={`More actions for ${s.name}`}><Icon name="more" /></button>
              )}
              items={[
                { label: 'How to connect it', icon: 'code', onSelect: () => onAsk('snippet') },
                { label: 'Edit', icon: 'edit', onSelect: () => onAsk('edit-source') },
                { label: 'Remove source', icon: 'trash', danger: true, divider: true, onSelect: () => onAsk('remove-source') },
              ]}
            />
          </span>
        ) : !removed ? (
          <button type="button" className="iconbtn" onClick={() => onAsk('snippet')} aria-label={`How to connect ${s.name}`} title="How to connect it"><Icon name="code" size={14} /></button>
        ) : null}
      </td>
    </tr>
  );
}

function ProjectForm({ project, onClose, onSaved }: { project: Project | null; onClose: () => void; onSaved: (p: Project) => void }) {
  const [name, setName] = useState(project?.name ?? '');
  const [slug, setSlug] = useState('');
  const [touched, setTouched] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const theSlug = project ? project.slug : touched ? slug.trim() : slugOf(name);
  const ok = name.trim() !== '' && (project ? name.trim() !== project.name : SLUG_OK.test(theSlug));
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      onSaved(project ? await renameProject(project.id, name.trim()) : await createProject({ name: name.trim(), slug: theSlug }));
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={project ? `Rename ${project.name}` : 'Add a project'}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !ok} onClick={() => void save()} data-testid="project-save">{busy ? 'Saving…' : project ? 'Save name' : 'Add project'}</button>
        </>
      }
    >
      <form className="set-form proj-form" onSubmit={(e) => { e.preventDefault(); if (ok && !busy) void save(); }}>
        <label className="field">
          <span className="field__label">Name</span>
          <input className="input" name="project-name" autoFocus value={name} maxLength={80} placeholder="Acme" onChange={(e) => setName(e.target.value)} />
          <span className="field__hint">One product. The name is a label and can be changed at any time.</span>
        </label>
        <label className="field">
          <span className="field__label">Slug</span>
          <input className="input input--mono" name="project-slug" value={theSlug} disabled={!!project} maxLength={64} spellCheck={false} autoCapitalize="off" placeholder="acme" onChange={(e) => { setTouched(true); setSlug(e.target.value); }} />
          <span className={`field__hint${!project && theSlug !== '' && !SLUG_OK.test(theSlug) ? ' is-bad' : ''}`}>
            {project ? 'The slug is permanent: every stored row of this project carries it, so it cannot be changed. Only the name can.' : SLUG_HINT}
          </span>
        </label>
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}

function SourceForm({ project, source, types, onClose, onSaved, onCreated }: {
  project: Project;
  source: Source | null;
  types: SourceType[];
  onClose: () => void;
  onSaved: () => void;
  onCreated: (f: Fresh) => void;
}) {
  const [name, setName] = useState(source?.name ?? '');
  const [type, setType] = useState<SourceType>(source?.type ?? types[0] ?? 'website');
  const [domains, setDomains] = useState((source?.domains ?? []).join(', '));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const ok = name.trim() !== '';
  const slug = slugOf(name);
  const taken = !source && slug !== '' && project.sources.some((s) => s.slug === slug);
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const doms = type === 'website' ? parseDomains(domains) : [];
      if (source) {
        await updateSource(source.id, { name: name.trim(), type, domains: doms });
        onSaved();
      } else {
        const r = await createSource(project.id, { name: name.trim(), type, domains: doms });
        onCreated({ source: r.source, token: r.key.token, snippet: r.snippet, rotated: false });
      }
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      title={source ? `Edit ${source.name}` : `Add a source to ${project.name}`}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>{source ? 'Cancel' : 'Not now'}</button>
          <button type="button" className="btn btn--primary" disabled={busy || !ok || taken} onClick={() => void save()} data-testid="source-save">{busy ? 'Saving…' : source ? 'Save changes' : 'Add source and show its key'}</button>
        </>
      }
    >
      <form className="set-form proj-form" onSubmit={(e) => { e.preventDefault(); if (ok && !taken && !busy) void save(); }}>
        <SourceFields types={types} name={name} type={type} domains={domains} onName={setName} onType={setType} onDomains={setDomains} autoFocus />
        {source ? (
          <p className="set-dim">The slug <code>{source.slug}</code> is permanent: stored rows carry it. Changing the name or type does not change the key.</p>
        ) : taken ? (
          <p className="set-error" role="alert">{project.name} already has a source with the slug “{slug}”. Choose another name.</p>
        ) : (
          slug !== '' && <p className="set-dim">Its rows will carry the slug <code>{slug}</code> in the field Source. The slug cannot be changed later; the name can.</p>
        )}
        {error && <p className="set-error" role="alert">{error}</p>}
      </form>
    </Modal>
  );
}

/** How a source is connected: the snippet with a placeholder where the key goes. */
function SnippetDialog({ source, admin, onClose, onRotate }: { source: Source; admin: boolean; onClose: () => void; onRotate: () => void }) {
  return (
    <Modal title={`How to connect ${source.name}`} onClose={onClose} footer={<button type="button" className="btn btn--primary" onClick={onClose}>Done</button>}>
      <div className="set-form">
        <pre className="proj-template" data-testid="snippet-template">{withOrigin(source.snippet_template)}</pre>
        <p className="set-dim">
          <code>{'{KEY}'}</code> stands for this source’s key. A key is shown in full only at the moment it is made, so it cannot be filled in here.
          {source.key_prefixes.length > 0 ? <> The current key starts with <code>{source.key_prefixes[0]}</code>.</> : ' This source has no key yet.'}
          {admin ? ' If the key is lost, rotate it: you get a new key with the complete snippet, and the old key stops working.' : ' Ask an admin if you need the key.'}
        </p>
        {admin && <p><button type="button" className="btn" onClick={onRotate}>Rotate key…</button></p>}
      </div>
    </Modal>
  );
}

function RotateDialog({ source, onClose, onDone }: { source: Source; onClose: () => void; onDone: (f: Fresh) => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // a fresh look at the dialog each time: never carry a stale error over
  useEffect(() => setError(null), [source.id]);
  const go = async () => {
    setBusy(true);
    setError(null);
    try {
      const k = await rotateSourceKey(source.id);
      onDone({ source, token: k.token, snippet: k.snippet, rotated: true });
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  const had = source.active_keys > 0;
  return (
    <Modal
      title={had ? `Rotate the key of ${source.name}?` : `Make a key for ${source.name}?`}
      size="sm"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className={`btn ${had ? 'btn--danger' : 'btn--primary'}`} disabled={busy} onClick={() => void go()} data-testid="rotate-go">{busy ? 'Working…' : had ? 'Rotate key' : 'Make key'}</button>
        </>
      }
    >
      <div className="set-confirm">
        {had ? (
          <>
            <p>You get a new key, shown once. <b>The current key stops working at once</b>: whatever still uses it is refused until it has the new one.</p>
            <p>Have the place where the key is configured open, so the gap is short.</p>
          </>
        ) : (
          <p>This source has no key yet. You get one, shown once, with the snippet to paste.</p>
        )}
      </div>
      {error && <p className="set-error" role="alert">{error}</p>}
    </Modal>
  );
}
