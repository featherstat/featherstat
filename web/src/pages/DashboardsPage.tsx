// Dashboards list: search, create, duplicate, delete, import / export JSON.
import { lazy, Suspense, useMemo, useRef, useState } from 'react';
import { Link, useNavigate } from 'react-router-dom';
import { createDashboard, deleteDashboard, getDashboard, listDashboards } from '../api/client';
import type { Dashboard, DashboardSummary } from '../api/types';
import { Icon } from '../components/Icon';
import { ProjectTag } from '../components/ProjectBits';
import { Field, Menu, Modal } from '../components/Overlay';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { formatAgo } from '../lib/format';
import { errorMessage, useAsync } from '../lib/hooks';
import { useCan } from '../store/auth';
import { download, parseDashboard, portableDashboard, slug } from '../lib/widgets';
import { DEFAULT_RANGE, DEFAULT_REFRESH_MS } from '../store/time';

const ExamplesGallery = lazy(() => import('../components/ExamplesGallery'));

export default function DashboardsPage() {
  const navigate = useNavigate();
  const { data, error, loading, reload } = useAsync((signal) => listDashboards(signal), []);
  const [q, setQ] = useState('');
  const [tag, setTag] = useState<string | null>(null);
  const [creating, setCreating] = useState(false);
  const [deleting, setDeleting] = useState<DashboardSummary | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const file = useRef<HTMLInputElement>(null);

  const all = useMemo(() => data?.dashboards ?? [], [data]);
  const tags = useMemo(() => [...new Set(all.flatMap((d) => d.tags ?? []))].sort(), [all]);
  const shown = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return all
      .filter((d) => !tag || (d.tags ?? []).includes(tag))
      .filter((d) => !needle || `${d.title} ${d.description ?? ''} ${(d.tags ?? []).join(' ')} ${d.id}`.toLowerCase().includes(needle))
      .sort((a, b) => a.title.localeCompare(b.title));
  }, [all, q, tag]);

  const canEdit = useCan('editor');

  const act = async (fn: () => Promise<void>) => {
    setBusy(true);
    setActionError(null);
    try {
      await fn();
    } catch (e) {
      setActionError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  const duplicate = (d: DashboardSummary) =>
    act(async () => {
      const doc = await getDashboard(d.id);
      await createDashboard({ ...portableDashboard(doc), title: `${doc.title} (copy)` });
      reload();
    });

  const exportJson = (d: DashboardSummary) =>
    act(async () => {
      const doc = await getDashboard(d.id);
      download(`${slug(doc.title)}.dashboard.json`, JSON.stringify(doc, null, 2), 'application/json');
    });

  const importFile = (f: File) =>
    act(async () => {
      const doc = parseDashboard(await f.text());
      // The id is dropped so an import never overwrites an existing dashboard.
      const saved = await createDashboard(portableDashboard(doc));
      if (saved.id) navigate(`/dashboards/${encodeURIComponent(saved.id)}`);
      else reload();
    });

  return (
    <div className="page">
      <header className="page__head">
        <div>
          <h1 className="page__title">Dashboards</h1>
          <p className="page__sub">{data ? `${all.length} dashboard${all.length === 1 ? '' : 's'}` : 'Grids of live widgets over your data'}</p>
        </div>
        <div className="page__actions">
          <input
            ref={file}
            type="file"
            accept="application/json,.json"
            hidden
            onChange={(e) => {
              const f = e.target.files?.[0];
              e.target.value = '';
              if (f) void importFile(f);
            }}
          />
          {canEdit && (
            <>
              <button type="button" className="btn" onClick={() => file.current?.click()} disabled={busy}>
                <Icon name="upload" size={14} /> Import JSON
              </button>
              <button type="button" className="btn btn--primary" onClick={() => setCreating(true)}>
                <Icon name="plus" size={14} /> New dashboard
              </button>
            </>
          )}
        </div>
      </header>

      <div className="toolbar">
        <div className="search">
          <Icon name="search" size={14} />
          <input className="input" type="search" placeholder="Search dashboards" value={q} onChange={(e) => setQ(e.target.value)} aria-label="Search dashboards" />
        </div>
        {tags.length > 0 && (
          <div className="tagfilter" role="group" aria-label="Filter by tag">
            <button type="button" className={`tag${tag === null ? ' is-on' : ''}`} onClick={() => setTag(null)}>All</button>
            {tags.map((t) => (
              <button key={t} type="button" className={`tag${tag === t ? ' is-on' : ''}`} onClick={() => setTag(tag === t ? null : t)}>{t}</button>
            ))}
          </div>
        )}
      </div>

      {actionError && <ErrorStrip message={actionError} />}

      {error && !data ? (
        <ErrorState message={error} onRetry={reload} />
      ) : !data ? (
        loading ? <Loading /> : <Empty />
      ) : shown.length === 0 ? (
        <>
          <Empty
            title={all.length ? 'No dashboards match' : 'No dashboards yet'}
            hint={all.length ? 'Try a different search or tag.' : 'Create one, import a dashboard JSON file, or add an example below to a new dashboard.'}
            action={!all.length && canEdit ? <button type="button" className="btn btn--primary" onClick={() => setCreating(true)}>New dashboard</button> : undefined}
          />
          {!all.length && <Suspense fallback={null}><ExamplesGallery compact heading="Start from an example" /></Suspense>}
        </>
      ) : (
        <div className="panel">
          {error && <ErrorStrip message={error} onRetry={reload} />}
          <table className="list">
            <thead>
              <tr>
                <th>Name</th>
                <th>Tags</th>
                <th>Owner</th>
                <th className="is-right">Widgets</th>
                <th className="is-right">Updated</th>
                <th aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {shown.map((d) => (
                <tr key={d.id}>
                  <td>
                    <Link className="list__title" to={`/dashboards/${encodeURIComponent(d.id)}`}>{d.title || d.id}</Link>
                    {d.project && <span className="list__pin"><ProjectTag project={d.project} source={d.source} title="Pinned: this dashboard always shows this project" /></span>}
                    {d.description && <span className="list__desc">{d.description}</span>}
                  </td>
                  <td>
                    <span className="list__tags">{(d.tags ?? []).map((t) => <span className="tag tag--static" key={t}>{t}</span>)}</span>
                  </td>
                  <td className="is-dim">{d.owner?.name ?? 'Built in'}</td>
                  <td className="is-right is-num">{d.widget_count}</td>
                  <td className="is-right is-dim" title={d.updated_by ? `Last edited by ${d.updated_by.name}` : undefined}>{formatAgo(d.updated_at)}{d.updated_by ? ` · ${d.updated_by.name}` : ''}</td>
                  <td className="list__menu">
                    <Menu
                      trigger={({ toggle }) => (
                        <button type="button" className="iconbtn" onClick={toggle} aria-label={`Actions for ${d.title}`}><Icon name="more" /></button>
                      )}
                      items={[
                        { label: 'Open', icon: 'expand', onSelect: () => navigate(`/dashboards/${encodeURIComponent(d.id)}`) },
                        ...(canEdit ? [{ label: 'Duplicate', icon: 'copy', onSelect: () => void duplicate(d) }] : []),
                        { label: 'Export JSON', icon: 'download', onSelect: () => void exportJson(d) },
                        ...(canEdit ? [{ label: 'Delete', icon: 'trash', danger: true, divider: true, onSelect: () => setDeleting(d) }] : []),
                      ]}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {creating && (
        <CreateDialog
          onClose={() => setCreating(false)}
          onCreated={(doc) => {
            setCreating(false);
            if (doc.id) navigate(`/dashboards/${encodeURIComponent(doc.id)}?edit=1`);
            else reload();
          }}
        />
      )}

      {deleting && (
        <Modal
          size="sm"
          title="Delete dashboard"
          onClose={() => setDeleting(null)}
          footer={
            <>
              <button type="button" className="btn" onClick={() => setDeleting(null)}>Cancel</button>
              <button
                type="button"
                className="btn btn--danger"
                disabled={busy}
                onClick={() =>
                  void act(async () => {
                    await deleteDashboard(deleting.id);
                    setDeleting(null);
                    reload();
                  })
                }
              >
                Delete
              </button>
            </>
          }
        >
          <p>Delete <strong>{deleting.title}</strong> and its {deleting.widget_count} widget{deleting.widget_count === 1 ? '' : 's'}? This cannot be undone. Export it first if you may want it back.</p>
          {actionError && <ErrorStrip message={actionError} />}
        </Modal>
      )}
    </div>
  );
}

function CreateDialog({ onClose, onCreated }: { onClose: () => void; onCreated: (d: Dashboard) => void }) {
  const [title, setTitle] = useState('');
  const [description, setDescription] = useState('');
  const [tags, setTags] = useState('');
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = async () => {
    if (!title.trim()) return;
    setBusy(true);
    setError(null);
    try {
      onCreated(
        await createDashboard({
          title: title.trim(),
          description: description.trim(),
          tags: tags.split(',').map((t) => t.trim()).filter(Boolean),
          time: { range: DEFAULT_RANGE },
          refresh_ms: DEFAULT_REFRESH_MS,
          variables: [],
          widgets: [],
        }),
      );
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      size="sm"
      title="New dashboard"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--primary" disabled={busy || !title.trim()} onClick={() => void submit()}>Create</button>
        </>
      }
    >
      <form
        className="stack"
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <Field label="Title"><input className="input" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} placeholder="Checkout health" /></Field>
        <Field label="Description"><input className="input" value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Optional" /></Field>
        <Field label="Tags" hint="Comma separated"><input className="input" value={tags} onChange={(e) => setTags(e.target.value)} placeholder="web, product" /></Field>
        {error && <ErrorStrip message={error} />}
        <button type="submit" hidden />
      </form>
    </Modal>
  );
}
