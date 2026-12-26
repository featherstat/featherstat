// Dashboard view: a 12-column drag/resize grid of widgets answered by ONE
// POST /api/query batch per refresh.
import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import ReactGridLayout, { useContainerWidth, type Layout } from 'react-grid-layout';
import 'react-grid-layout/css/styles.css';
import { Link, useNavigate, useParams, useSearchParams } from 'react-router-dom';
import { createDashboard, getDashboard, getValues, updateDashboard } from '../api/client';
import type { Dashboard, DashboardVariable, Schema, Widget, WidgetType } from '../api/types';
import { Icon } from '../components/Icon';
import { ProjectTag, ScopeFields } from '../components/ProjectBits';
import { Field, Menu, Modal, Popover, type MenuItem } from '../components/Overlay';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { formatAgo, formatShort } from '../lib/format';
import { errorMessage, useBatchQuery, useDebounced, useSchema } from '../lib/hooks';
import { useCan } from '../store/auth';
import type { VarValues } from '../lib/vars';
import {
  download, exploreHref, newWidget, nextLayout, portableDashboard, resultToCsv, slug, SPARK_SUFFIX, uid,
  WIDGET_TYPES, widgetDef, widgetQueries,
} from '../lib/widgets';
import { pinRef, useScope } from '../store/scope';
import { useTime } from '../store/time';
import { explainHrefForWidget } from '../lib/insights';
import { WidgetBody } from '../widgets/WidgetBody';
import { WidgetCard } from '../widgets/WidgetCard';
import { TypeGlyph, WidgetEditor } from '../widgets/WidgetEditor';

const COLS = 12;
const ROW_HEIGHT = 76;
const GAP = 8;
const VAR_PREFIX = 'v.';

export default function DashboardPage() {
  const { id = '' } = useParams();
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const { schema } = useSchema();

  const [doc, setDoc] = useState<Dashboard | null>(null);
  const [draft, setDraft] = useState<Dashboard | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [saveError, setSaveError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  // viewers look; the server refuses their saves anyway, so the edit controls are not offered
  const canEdit = useCan('editor');
  const [editingWanted, setEditing] = useState(params.get('edit') === '1');
  const editing = editingWanted && canEdit;
  const [editorTarget, setEditorTarget] = useState<{ widget: Widget; isNew: boolean } | null>(null);
  const [fullscreen, setFullscreen] = useState<string | null>(null);
  const [nonce, setNonce] = useState(0);

  // ---- load
  useEffect(() => {
    const ac = new AbortController();
    setDoc(null);
    setDraft(null);
    setLoadError(null);
    getDashboard(id, ac.signal).then(
      (d) => {
        if (ac.signal.aborted) return;
        const safe: Dashboard = { ...d, widgets: Array.isArray(d.widgets) ? d.widgets : [] };
        // A pinned dashboard is about its own project whatever the top bar says: put the pin
        // in effect before the first widget asks for data.
        useScope.getState().setPin(pinRef(useScope.getState().projects, safe.project, safe.source));
        setDoc(safe);
        setDraft(safe);
        useTime.getState().applyDefault(safe.time?.range, safe.refresh_ms);
      },
      (e) => !ac.signal.aborted && setLoadError(errorMessage(e)),
    );
    return () => ac.abort();
  }, [id, nonce]);

  // The pin follows the draft (changing it in edit mode shows the other project at once), and
  // ends when the page is left.
  const pinProject = draft?.project ?? null;
  const pinSource = draft?.source ?? null;
  const hasDraft = draft !== null;
  useLayoutEffect(() => {
    if (hasDraft) useScope.getState().setPin(pinRef(useScope.getState().projects, pinProject, pinSource));
  }, [hasDraft, pinProject, pinSource]);
  useLayoutEffect(() => () => useScope.getState().setPin(null), [id]);

  // The browser tab names the dashboard, not just the section.
  const docTitle = doc?.title;
  useEffect(() => {
    if (!docTitle) return;
    const before = document.title;
    document.title = `${docTitle} · Featherstat`;
    return () => {
      document.title = before;
    };
  }, [docTitle]);

  const dirty = useMemo(() => !!doc && !!draft && JSON.stringify(doc) !== JSON.stringify(draft), [doc, draft]);

  useEffect(() => {
    if (!dirty) return;
    const warn = (e: BeforeUnloadEvent) => e.preventDefault();
    window.addEventListener('beforeunload', warn);
    return () => window.removeEventListener('beforeunload', warn);
  }, [dirty]);

  // ---- template variables: the URL (`v.name=`) wins over the stored default
  const variables = useMemo(() => draft?.variables ?? [], [draft]);
  const vars = useMemo<VarValues>(() => {
    const out: VarValues = {};
    for (const v of variables) out[v.name] = params.get(VAR_PREFIX + v.name) ?? v.value ?? '*';
    return out;
  }, [variables, params]);

  const setVar = (name: string, value: string) =>
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        const def = variables.find((v) => v.name === name)?.value ?? '*';
        if (value === def) next.delete(VAR_PREFIX + name);
        else next.set(VAR_PREFIX + name, value);
        return next;
      },
      { replace: true },
    );

  // ---- which widgets are on screen
  const [visible, setVisible] = useState<ReadonlySet<string>>(() => new Set());
  const pendingVis = useRef(new Map<string, boolean>());
  const visRaf = useRef<number | null>(null);
  const onVisible = useCallback((wid: string, v: boolean) => {
    pendingVis.current.set(wid, v);
    visRaf.current ??= requestAnimationFrame(() => {
      visRaf.current = null;
      const changes = pendingVis.current;
      pendingVis.current = new Map();
      setVisible((prev) => {
        const next = new Set(prev);
        changes.forEach((on, k) => (on ? next.add(k) : next.delete(k)));
        return next.size === prev.size && [...next].every((k) => prev.has(k)) ? prev : next;
      });
    });
  }, []);
  useEffect(() => () => {
    if (visRaf.current !== null) cancelAnimationFrame(visRaf.current);
  }, []);

  // ---- one batch for every visible widget
  const widgets = useMemo(() => draft?.widgets ?? [], [draft]);
  const queries = useMemo(
    () => widgets.filter((w) => visible.has(w.id) || w.id === fullscreen).flatMap((w) => widgetQueries(w, vars)),
    [widgets, visible, vars, fullscreen],
  );
  // Scrolling reveals widgets a few at a time; wait a beat so they share a request.
  const batch = useBatchQuery(useDebounced(queries, 40));

  // ---- editing
  const mutate = (fn: (d: Dashboard) => Dashboard) => setDraft((d) => (d ? fn(d) : d));
  const setWidgets = (fn: (w: Widget[]) => Widget[]) => mutate((d) => ({ ...d, widgets: fn(d.widgets) }));

  const layout = useMemo<Layout>(
    () => widgets.map((w) => ({ i: w.id, x: w.layout.x, y: w.layout.y, w: w.layout.w, h: w.layout.h, minW: 2, minH: w.type === 'note' || w.type === 'value' ? 1 : 2 })),
    [widgets],
  );

  const onLayoutChange = (next: Layout) => {
    // The grid also reports its own compaction on mount; only user edits are kept.
    if (!editing) return;
    setWidgets((ws) => {
      let changed = false;
      const out = ws.map((w) => {
        const l = next.find((n) => n.i === w.id);
        if (!l || (l.x === w.layout.x && l.y === w.layout.y && l.w === w.layout.w && l.h === w.layout.h)) return w;
        changed = true;
        return { ...w, layout: { x: l.x, y: l.y, w: l.w, h: l.h } };
      });
      return changed ? out : ws;
    });
  };

  const addWidget = (type: WidgetType) => {
    const def = widgetDef(type);
    setEditorTarget({ widget: newWidget(type, schema, nextLayout(widgets, def.size)), isNew: true });
  };

  const saveWidget = (w: Widget) => {
    setWidgets((ws) => (ws.some((x) => x.id === w.id) ? ws.map((x) => (x.id === w.id ? w : x)) : [...ws, w]));
    setEditorTarget(null);
  };

  const duplicateWidget = (w: Widget) => {
    const nid = uid();
    const copy: Widget = JSON.parse(JSON.stringify(w)) as Widget;
    copy.id = nid;
    copy.title = `${w.title} (copy)`;
    if (copy.query && 'id' in copy.query) copy.query.id = nid;
    setWidgets((ws) => [...ws, { ...copy, layout: nextLayout(ws, { w: w.layout.w, h: w.layout.h }) }]);
  };

  /** Leave edit mode, and drop the `?edit=1` a new dashboard was opened with so a reload stays out of it. */
  const leaveEdit = () => {
    setEditing(false);
    if (params.has('edit')) {
      setParams(
        (p) => {
          const next = new URLSearchParams(p);
          next.delete('edit');
          return next;
        },
        { replace: true },
      );
    }
  };

  const save = async (next: Dashboard | null = draft) => {
    if (!next) return;
    setSaving(true);
    setSaveError(null);
    try {
      const stored = await updateDashboard(id, { ...next, tags: (next.tags ?? []).filter(Boolean) });
      const safe: Dashboard = { ...stored, widgets: Array.isArray(stored.widgets) ? stored.widgets : [] };
      setDoc(safe);
      setDraft(safe);
      leaveEdit();
    } catch (e) {
      setSaveError(errorMessage(e));
    } finally {
      setSaving(false);
    }
  };

  const discard = () => {
    setDraft(doc);
    leaveEdit();
    setSaveError(null);
  };

  const saveDefaults = () => {
    if (!draft) return;
    const t = useTime.getState();
    const next: Dashboard = {
      ...draft,
      time: t.range ? { range: t.range } : draft.time,
      refresh_ms: t.refreshMs,
      variables: (draft.variables ?? []).map((v) => ({ ...v, value: vars[v.name] ?? v.value })),
    };
    setDraft(next);
    void save(next);
  };

  const duplicateDashboard = async () => {
    if (!draft) return;
    try {
      const created = await createDashboard({ ...portableDashboard(draft), title: `${draft.title} (copy)` });
      if (created.id) navigate(`/dashboards/${encodeURIComponent(created.id)}`);
    } catch (e) {
      setSaveError(errorMessage(e));
    }
  };

  const widgetMenu = (w: Widget): MenuItem[] => {
    const def = widgetDef(w.type);
    const result = batch.results[w.id];
    const csv = result ? resultToCsv(result) : null;
    const items: MenuItem[] = [
      ...(canEdit ? [{ label: 'Edit', icon: 'edit', onSelect: () => setEditorTarget({ widget: w, isNew: false }) }, { label: 'Duplicate', icon: 'copy', onSelect: () => duplicateWidget(w) }] : []),
      { label: 'View full screen', icon: 'expand', onSelect: () => setFullscreen(w.id) },
    ];
    if (def.kind === 'query') {
      items.push({ label: 'Open in Explore', icon: 'explore', onSelect: () => navigate(exploreHref(w, vars)) });
      const why = w.type === 'timeseries' || w.type === 'value' ? explainHrefForWidget(w, vars) : null;
      if (why) items.push({ label: 'Explain a change', icon: 'insights', onSelect: () => navigate(why) });
      items.push({ label: 'Export CSV', icon: 'download', disabled: !csv, onSelect: () => csv && download(`${slug(w.title)}.csv`, csv, 'text/csv') });
    }
    if (canEdit) items.push({ label: 'Delete', icon: 'trash', danger: true, divider: true, onSelect: () => setWidgets((ws) => ws.filter((x) => x.id !== w.id)) });
    return items;
  };

  if (loadError) {
    return (
      <div className="page">
        <Link className="backlink" to="/dashboards"><Icon name="back" size={13} /> Dashboards</Link>
        <ErrorState message={loadError} onRetry={() => setNonce((n) => n + 1)} />
      </div>
    );
  }
  if (!draft) return <div className="page"><Loading label="Loading dashboard" /></div>;

  const fsWidget = fullscreen ? widgets.find((w) => w.id === fullscreen) : undefined;

  return (
    <div className="page page--dash">
      <header className="dash__head">
        <div className="dash__titles">
          <Link className="backlink" to="/dashboards"><Icon name="back" size={13} /> Dashboards</Link>
          {editing ? (
            <div className="dash__edit-titles">
              <input className="input dash__title-input" value={draft.title} aria-label="Dashboard title" onChange={(e) => mutate((d) => ({ ...d, title: e.target.value }))} />
              <input className="input" value={draft.description ?? ''} placeholder="Description" aria-label="Description" onChange={(e) => mutate((d) => ({ ...d, description: e.target.value }))} />
              <input
                className="input dash__tags-input"
                value={(draft.tags ?? []).join(', ')}
                placeholder="tags, comma separated"
                aria-label="Tags"
                onChange={(e) => mutate((d) => ({ ...d, tags: e.target.value.split(',').map((t) => t.trim()).filter((t, i, a) => t || i === a.length - 1) }))}
              />
              <div className="dash__pin" data-testid="dash-pin">
                <ScopeFields
                  project={draft.project ?? null}
                  source={draft.source ?? null}
                  onChange={(project, source) => mutate((d) => ({ ...d, project, source }))}
                  projectLabel="Pinned to"
                  allLabel="Not pinned: follows the project in the top bar"
                />
              </div>
            </div>
          ) : (
            <div className="dash__titleline">
              <h1 className="page__title">{draft.title}</h1>
              {draft.project && (
                <span className="dash__pinned" title="This dashboard is pinned: it always shows this project, whatever is chosen in the top bar. Change it under Edit." data-testid="dash-pinned">
                  <Icon name="pin" size={12} /> Pinned to <ProjectTag project={draft.project} source={draft.source} />
                </span>
              )}
              {(draft.tags ?? []).filter(Boolean).map((t) => <span className="tag tag--static" key={t}>{t}</span>)}
              {draft.description && <span className="dash__desc">{draft.description}</span>}
            </div>
          )}
        </div>
        <div className="page__actions">
          {dirty && canEdit && <span className="dash__dirty">Unsaved changes</span>}
          {!(dirty && canEdit) && doc?.updated_at ? (
            <span className="dash__saved" title={[doc.owner ? `Owner: ${doc.owner.name}` : 'A built-in dashboard', doc.created_by ? `Created by ${doc.created_by.name}` : '', doc.updated_by ? `Last edited by ${doc.updated_by.name}` : ''].filter(Boolean).join('\n')}>
              Saved {formatAgo(doc.updated_at)}{doc.updated_by ? ` by ${doc.updated_by.name}` : ''}
            </span>
          ) : null}
          {canEdit && <Popover
            align="end"
            className="palette"
            trigger={({ toggle }) => (
              <button type="button" className="btn" onClick={toggle}><Icon name="plus" size={14} /> Add widget</button>
            )}
          >
            {(close) => (
              <div className="palette__grid">
                {WIDGET_TYPES.map((t) => (
                  <button
                    key={t.type}
                    type="button"
                    className="palette__item"
                    onClick={() => {
                      close();
                      addWidget(t.type);
                    }}
                  >
                    <TypeGlyph type={t.type} />
                    <span className="palette__label">{t.label}</span>
                    <span className="palette__hint">{t.hint}</span>
                  </button>
                ))}
              </div>
            )}
          </Popover>}
          {!canEdit ? null : editing || dirty ? (
            <>
              <button type="button" className="btn" onClick={discard} disabled={saving}>Discard</button>
              {!editing && <button type="button" className="btn" onClick={() => setEditing(true)}><Icon name="edit" size={14} /> Edit layout</button>}
              <button type="button" className="btn btn--primary" onClick={() => void save()} disabled={saving || (!dirty && !editing)}>
                <Icon name="save" size={14} /> {saving ? 'Saving…' : 'Save'}
              </button>
            </>
          ) : (
            <button type="button" className="btn" onClick={() => setEditing(true)}><Icon name="edit" size={14} /> Edit</button>
          )}
          <Menu
            trigger={({ toggle }) => (
              <button type="button" className="iconbtn iconbtn--bordered" onClick={toggle} aria-label="Dashboard menu"><Icon name="more" /></button>
            )}
            items={[
              ...(canEdit ? [{ label: 'Save current time & variables as default', icon: 'clock', onSelect: saveDefaults }, { label: 'Duplicate dashboard', icon: 'copy', onSelect: () => void duplicateDashboard() }] : []),
              { label: 'Export JSON', icon: 'download', onSelect: () => download(`${slug(draft.title)}.dashboard.json`, JSON.stringify(draft, null, 2), 'application/json') },
            ]}
          />
        </div>
      </header>

      {(variables.length > 0 || editing) && (
        <div className="varbar">
          {variables.map((v) => (
            <VarSelect
              key={v.name}
              variable={v}
              value={vars[v.name]}
              onChange={(val) => setVar(v.name, val)}
              onRemove={editing ? () => mutate((d) => ({ ...d, variables: (d.variables ?? []).filter((x) => x.name !== v.name) })) : undefined}
            />
          ))}
          {editing && (
            <AddVariable
              schema={schema}
              taken={variables.map((v) => v.name)}
              onAdd={(v) => mutate((d) => ({ ...d, variables: [...(d.variables ?? []), v] }))}
            />
          )}
          {variables.length > 0 && !editing && <span className="varbar__hint">Use <code>${variables[0].name}</code> in widget filters</span>}
        </div>
      )}

      {saveError && <ErrorStrip message={`Could not save: ${saveError}`} onRetry={() => void save()} />}
      {batch.error && Object.keys(batch.results).length > 0 && <ErrorStrip message={`Refresh failed: ${batch.error}`} onRetry={batch.refetch} />}

      {widgets.length === 0 ? (
        <Empty
          title="This dashboard is empty"
          hint={canEdit ? 'Add a widget to start: a time series, a big number, a top list…' : 'Nothing has been added to it yet.'}
          action={canEdit ? <button type="button" className="btn btn--primary" onClick={() => addWidget('timeseries')}><Icon name="plus" size={14} /> Add a time series</button> : undefined}
        />
      ) : (
        <WidgetGrid layout={layout} editing={editing} onLayoutChange={onLayoutChange}>
          {widgets.map((w) => (
            <div key={w.id} className="grid__item">
              <WidgetCard
                widget={w}
                vars={vars}
                result={batch.results[w.id]}
                spark={batch.results[w.id + SPARK_SUFFIX]}
                batchError={batch.error}
                refreshing={batch.pending.has(w.id)}
                editing={editing}
                menu={widgetMenu(w)}
                onVisible={onVisible}
              />
            </div>
          ))}
        </WidgetGrid>
      )}

      {editorTarget && (
        <WidgetEditor widget={editorTarget.widget} isNew={editorTarget.isNew} vars={vars} onSave={saveWidget} onClose={() => setEditorTarget(null)} />
      )}

      {fsWidget && (
        <Modal size="full" title={fsWidget.title} onClose={() => setFullscreen(null)} className="fullscreen">
          <div className="widget__body fullscreen__body">
            <WidgetBody widget={fsWidget} vars={vars} result={batch.results[fsWidget.id]} spark={batch.results[fsWidget.id + SPARK_SUFFIX]} batchError={batch.error} />
          </div>
        </Modal>
      )}
    </div>
  );
}

// ------------------------------------------------------------------ grid

function WidgetGrid({ layout, editing, onLayoutChange, children }: { layout: Layout; editing: boolean; onLayoutChange: (l: Layout) => void; children: React.ReactNode }) {
  const { width, containerRef, mounted } = useContainerWidth();
  return (
    <div className={`grid${editing ? ' grid--editing' : ''}`} ref={containerRef}>
      {mounted && (
        <ReactGridLayout
          layout={layout}
          width={width}
          gridConfig={{ cols: COLS, rowHeight: ROW_HEIGHT, margin: [GAP, GAP], containerPadding: [0, 0] }}
          dragConfig={{ enabled: editing, handle: '.widget__drag', cancel: '.widget__menu, .latency' }}
          resizeConfig={{ enabled: editing, handles: ['se'] }}
          onLayoutChange={onLayoutChange}
        >
          {children}
        </ReactGridLayout>
      )}
    </div>
  );
}

// ------------------------------------------------------------- variables

function VarSelect({ variable, value, onChange, onRemove }: { variable: DashboardVariable; value: string; onChange: (v: string) => void; onRemove?: () => void }) {
  return (
    <span className="var">
      <Popover
        className="var__panel"
        trigger={({ toggle, open }) => (
          <button type="button" className={`var__btn${open ? ' is-open' : ''}${value !== '*' ? ' is-set' : ''}`} onClick={toggle} aria-haspopup="listbox">
            <span className="var__name">${variable.name}</span>
            <span className="var__value">{value === '*' ? 'All' : value}</span>
            <Icon name="chevron" size={12} />
          </button>
        )}
      >
        {(close) => (
          <VarOptions
            variable={variable}
            value={value}
            onPick={(v) => {
              onChange(v);
              close();
            }}
          />
        )}
      </Popover>
      {onRemove && (
        <button type="button" className="var__remove" onClick={onRemove} aria-label={`Remove variable ${variable.name}`} title="Remove variable">×</button>
      )}
    </span>
  );
}

function VarOptions({ variable, value, onPick }: { variable: DashboardVariable; value: string; onPick: (v: string) => void }) {
  const [q, setQ] = useState('');
  const dq = useDebounced(q, 150);
  const [state, setState] = useState<{ items: { value: string; count: number }[]; error: string | null; loading: boolean }>({ items: [], error: null, loading: true });
  useEffect(() => {
    const ac = new AbortController();
    const { from, to } = useTime.getState();
    setState((s) => ({ ...s, loading: true }));
    getValues({ dataset: variable.dataset, field: variable.field, q: dq || undefined, from, to, limit: 50 }, ac.signal).then(
      (r) => !ac.signal.aborted && setState({ items: (r.values ?? []).filter((v) => v.value !== null && v.value !== '').map((v) => ({ value: String(v.value), count: v.count })), error: null, loading: false }),
      (e) => !ac.signal.aborted && setState({ items: [], error: errorMessage(e), loading: false }),
    );
    return () => ac.abort();
  }, [variable.dataset, variable.field, dq]);
  return (
    <div>
      <div className="search var__search">
        <Icon name="search" size={13} />
        <input
          className="input"
          autoFocus
          value={q}
          placeholder={`Search ${variable.field}`}
          aria-label={`Search values of ${variable.field}`}
          onChange={(e) => setQ(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && q.trim()) onPick(q.trim());
          }}
        />
      </div>
      <ul className="var__list" role="listbox">
        <li>
          <button type="button" role="option" aria-selected={value === '*'} className={`var__opt${value === '*' ? ' is-on' : ''}`} onClick={() => onPick('*')}>
            <span className="timepicker__check">{value === '*' && <Icon name="check" size={14} />}</span>
            <span>All</span>
            <kbd>*</kbd>
          </button>
        </li>
        {state.items.map((it) => (
          <li key={it.value}>
            <button type="button" role="option" aria-selected={value === it.value} className={`var__opt${value === it.value ? ' is-on' : ''}`} onClick={() => onPick(it.value)}>
              <span className="timepicker__check">{value === it.value && <Icon name="check" size={14} />}</span>
              <span className="var__optlabel">{it.value}</span>
              <span className="var__count">{formatShort(it.count)}</span>
            </button>
          </li>
        ))}
      </ul>
      {state.error && <div className="var__note var__note--error">{state.error}</div>}
      {!state.error && !state.loading && state.items.length === 0 && <div className="var__note">No values{q ? ' match: press Enter to use what you typed' : ' in this time range'}</div>}
    </div>
  );
}

function AddVariable({ schema, taken, onAdd }: { schema: Schema | null; taken: string[]; onAdd: (v: DashboardVariable) => void }) {
  const [name, setName] = useState('');
  const [dataset, setDataset] = useState('');
  const [field, setField] = useState('');
  const ds = schema?.datasets.find((d) => d.name === (dataset || schema.datasets[0]?.name));
  const fields = ds?.fields.filter((f) => f.role === 'dimension' && f.type !== 'text').map((f) => f.name) ?? [];
  const cleanName = name.trim().replace(/^\$/, '');
  const valid = /^[A-Za-z_]\w*$/.test(cleanName) && !taken.includes(cleanName) && !!field.trim() && !!ds;
  return (
    <Popover
      className="var__form"
      trigger={({ toggle }) => (
        <button type="button" className="btn btn--sm btn--ghost" onClick={toggle}><Icon name="plus" size={13} /> Variable</button>
      )}
    >
      {(close) => (
        <form
          className="stack"
          onSubmit={(e) => {
            e.preventDefault();
            if (!valid || !ds) return;
            onAdd({ name: cleanName, dataset: ds.name, field: field.trim(), value: '*' });
            setName('');
            setField('');
            close();
          }}
        >
          <Field label="Dataset">
            <select className="select" value={ds?.name ?? ''} onChange={(e) => setDataset(e.target.value)}>
              {(schema?.datasets ?? []).map((d) => <option key={d.name} value={d.name}>{d.label || d.name}</option>)}
            </select>
          </Field>
          <Field label="Field">
            <input
              className="input input--mono"
              list="addvar-fields"
              value={field}
              placeholder="project"
              spellCheck={false}
              onChange={(e) => {
                setField(e.target.value);
                if (!name) setName(e.target.value.replace(/\W+/g, '_'));
              }}
            />
            <datalist id="addvar-fields">{fields.map((f) => <option key={f} value={f} />)}</datalist>
          </Field>
          <Field label="Name" hint={cleanName ? `Use $${cleanName} in filters, e.g. ${field || 'field'}:$${cleanName}` : 'Letters, digits and _'}>
            <input className="input input--mono" value={name} placeholder="project" spellCheck={false} onChange={(e) => setName(e.target.value)} />
          </Field>
          {!schema && <span className="field__hint">The schema has not loaded; datasets are unavailable.</span>}
          <button type="submit" className="btn btn--primary btn--sm" disabled={!valid}>Add variable</button>
        </form>
      )}
    </Popover>
  );
}
