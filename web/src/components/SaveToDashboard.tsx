// "Add to dashboard": put one widget on an existing dashboard or a new one.
// Used by Explore and by the examples gallery.
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { createDashboard, getDashboard, listDashboards, updateDashboard } from '../api/client';
import type { Widget, WidgetDisplay, WidgetQuery, WidgetType } from '../api/types';
import { errorMessage, useAsync } from '../lib/hooks';
import { nextLayout, uid, widgetDef } from '../lib/widgets';
import { DEFAULT_RANGE, DEFAULT_REFRESH_MS, useTime } from '../store/time';
import { Icon } from './Icon';
import { Field, Modal, Segmented } from './Overlay';
import { ErrorState, ErrorStrip, Loading } from './States';

export interface WidgetDraft {
  type: WidgetType;
  title: string;
  query: WidgetQuery;
  display?: WidgetDisplay;
}

export function SaveToDashboard({ draft, onClose, doneLabel = 'Keep exploring' }: { draft: WidgetDraft; onClose: () => void; doneLabel?: string }) {
  const list = useAsync((signal) => listDashboards(signal), []);
  const [mode, setMode] = useState<'existing' | 'new'>('existing');
  const [target, setTarget] = useState('');
  const [newTitle, setNewTitle] = useState('');
  const def = widgetDef(draft.type);
  const [title, setTitle] = useState(() => draft.title || def.label);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<{ id: string; title: string } | null>(null);

  const dashboards = list.data?.dashboards ?? [];
  useEffect(() => {
    if (!target && dashboards.length) setTarget(dashboards[0].id);
    if (list.data && !dashboards.length) setMode('new');
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [list.data]);

  const canSave = !busy && !!title.trim() && (mode === 'new' ? !!newTitle.trim() : !!target);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const id = uid();
      const make = (existing: Widget[]): Widget => ({
        id,
        type: draft.type,
        title: title.trim(),
        layout: nextLayout(existing, def.size),
        query: def.kind === 'query' ? ({ ...draft.query, id, shape: def.shape! } as WidgetQuery) : draft.query,
        display: draft.display ?? {},
      });
      if (mode === 'new') {
        const created = await createDashboard({
          title: newTitle.trim(),
          description: '',
          tags: [],
          time: { range: useTime.getState().range ?? DEFAULT_RANGE },
          refresh_ms: DEFAULT_REFRESH_MS,
          variables: [],
          widgets: [make([])],
        });
        setDone({ id: created.id ?? '', title: created.title });
      } else {
        // Read-modify-write: fetch the latest document so nothing saved meanwhile is lost.
        const doc = await getDashboard(target);
        const widgets = Array.isArray(doc.widgets) ? doc.widgets : [];
        const stored = await updateDashboard(target, { ...doc, widgets: [...widgets, make(widgets)] });
        setDone({ id: stored.id ?? target, title: stored.title });
      }
    } catch (e) {
      setError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Modal
      size="sm"
      title="Add to dashboard"
      onClose={onClose}
      footer={
        done ? (
          <>
            <button type="button" className="btn" onClick={onClose}>{doneLabel}</button>
            {done.id && <Link className="btn btn--primary" to={`/dashboards/${encodeURIComponent(done.id)}`}>Open dashboard</Link>}
          </>
        ) : (
          <>
            <button type="button" className="btn" onClick={onClose}>Cancel</button>
            <button type="button" className="btn btn--primary" disabled={!canSave} onClick={() => void save()}>{busy ? 'Saving…' : 'Add widget'}</button>
          </>
        )
      }
    >
      {done ? (
        <p><Icon name="check" size={14} /> Added <strong>{title}</strong> to <strong>{done.title}</strong>.</p>
      ) : (
        <div className="stack">
          <Field label="Widget title"><input className="input" autoFocus value={title} onChange={(e) => setTitle(e.target.value)} /></Field>
          <Segmented
            ariaLabel="Destination"
            value={mode}
            options={[{ value: 'existing', label: 'Existing dashboard' }, { value: 'new', label: 'New dashboard' }]}
            onChange={setMode}
          />
          {mode === 'existing' ? (
            list.error && !list.data ? (
              <ErrorState compact message={list.error} onRetry={list.reload} />
            ) : !list.data ? (
              <Loading label="Loading dashboards" />
            ) : dashboards.length === 0 ? (
              <p className="field__hint">There are no dashboards yet: create a new one.</p>
            ) : (
              <Field label="Dashboard">
                <select className="select" value={target} onChange={(e) => setTarget(e.target.value)}>
                  {dashboards.map((d) => <option key={d.id} value={d.id}>{d.title || d.id}</option>)}
                </select>
              </Field>
            )
          ) : (
            <Field label="Dashboard title"><input className="input" value={newTitle} onChange={(e) => setNewTitle(e.target.value)} placeholder="My dashboard" /></Field>
          )}
          {error && <ErrorStrip message={error} />}
        </div>
      )}
    </Modal>
  );
}
