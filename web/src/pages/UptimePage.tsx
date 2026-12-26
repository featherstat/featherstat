// Uptime: the monitors from /api/monitors as status rows (polled every 5 s), a modal
// to create / edit them, and a detail panel charting one monitor's probes from the
// `checks` dataset over the global time range.
import { useEffect, useMemo, useState } from 'react';
import { useNavigate, useSearchParams } from 'react-router-dom';
import { deleteMonitor, getAlertStates, getValues, listMonitors, postQuery, postRows, tzOffsetMin, updateMonitor } from '../api/client';
import type { Monitor, Query } from '../api/types';
import { UptimeBars } from '../components/charts/UptimeBars';
import { DataTable, type DataColumn } from '../components/DataTable';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { MonitorForm, monitorInput } from '../components/MonitorForm';
import { Menu, Modal, Toggle } from '../components/Overlay';
import { ResultView } from '../components/ResultView';
import { ErrorState, ErrorStrip, Loading } from '../components/States';
import { formatAgo, formatDateTime, formatDuration, formatRatio } from '../lib/format';
import { errorMessage, useAsync, useOnTick, usePoll } from '../lib/hooks';
import { useCan } from '../store/auth';
import { quoteValue } from '../lib/vars';
import { useTime } from '../store/time';
import '../components/analysis.css';
import './UptimePage.css';

const POLL_MS = 5000;
const STATUS_WORD: Record<Monitor['status'], string> = { up: 'Up', down: 'Down', unknown: 'Pending' };

type Editing = { monitor: Monitor | null; name?: string } | null;

const ms = (v: number | null | undefined) => (v === null || v === undefined ? '–' : formatDuration(v));
const every = (s: number) => (s < 60 ? `${s} s` : s % 3600 === 0 ? `${s / 3600} h` : `${Math.round(s / 60)} min`);

export default function UptimePage() {
  const canEdit = useCan('editor');
  const poll = usePoll((signal) => listMonitors(signal), POLL_MS);
  // Which monitors have an alert firing right now (their "Notify" setting is an alert rule).
  const alertStates = usePoll((signal) => getAlertStates(signal), POLL_MS * 2);
  const alerting = useMemo(() => new Set((alertStates.data?.states ?? []).filter((s) => s.state === 'firing' && s.monitor_id).map((s) => s.monitor_id as string)), [alertStates.data]);
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const selectedId = params.get('m');
  const [editing, setEditing] = useState<Editing>(null);
  const [deleting, setDeleting] = useState<Monitor | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  // Optimistic enabled state while a PUT is in flight.
  const [pending, setPending] = useState<Record<string, boolean>>({});

  const monitors = useMemo(
    () => (poll.data?.monitors ?? []).map((m) => (m.id in pending ? { ...m, enabled: pending[m.id] } : m)),
    [poll.data, pending],
  );
  const selected = monitors.find((m) => m.id === selectedId) ?? null;

  const select = (id: string | null) =>
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        if (id) next.set('m', id);
        else next.delete('m');
        return next;
      },
      { replace: true },
    );

  const toggle = async (m: Monitor, enabled: boolean) => {
    setActionError(null);
    setPending((p) => ({ ...p, [m.id]: enabled }));
    try {
      await updateMonitor(m.id, { ...monitorInput(m), enabled });
      poll.reload();
    } catch (e) {
      setActionError(`Could not ${enabled ? 'enable' : 'disable'} ${m.name}: ${errorMessage(e)}`);
    } finally {
      // Drop the override once the next poll has had time to land.
      setTimeout(() => setPending(({ [m.id]: _drop, ...rest }) => rest), 600);
    }
  };

  const head = (
    <header className="page__head">
      <div>
        <h1 className="page__title">Uptime</h1>
        <p className="page__sub">HTTP probes sent from the Featherstat server · status refreshes every {POLL_MS / 1000} s</p>
      </div>
      {canEdit && (
        <div className="page__actions">
          <button type="button" className="btn btn--primary" onClick={() => setEditing({ monitor: null })}>
            <Icon name="plus" size={14} /> New monitor
          </button>
        </div>
      )}
    </header>
  );

  const dialogs = (
    <>
      {editing && (
        <MonitorForm
          monitor={editing.monitor}
          initial={editing.name ? { name: editing.name } : undefined}
          takenNames={monitors.filter((m) => m.id !== editing.monitor?.id).map((m) => m.name)}
          onClose={() => setEditing(null)}
          onSaved={(m) => {
            const created = !editing.monitor;
            setEditing(null);
            poll.reload();
            if (created) select(m.id);
          }}
        />
      )}
      {deleting && (
        <DeleteDialog
          monitor={deleting}
          onClose={() => setDeleting(null)}
          onDeleted={() => {
            if (deleting.id === selectedId) select(null);
            setDeleting(null);
            poll.reload();
          }}
        />
      )}
    </>
  );

  if (!poll.data) {
    return (
      <div className="page page--uptime">
        {head}
        <section className="panel ana-state">{poll.error ? <ErrorState message={poll.error} onRetry={poll.reload} /> : <Loading label="Loading monitors" />}</section>
        {dialogs}
      </div>
    );
  }

  if (monitors.length === 0) {
    return (
      <div className="page page--uptime">
        {head}
        {poll.error && <ErrorStrip message={`Last poll failed: ${poll.error}`} onRetry={poll.reload} />}
        <FirstRun onCreate={(name) => setEditing({ monitor: null, name })} />
        {dialogs}
      </div>
    );
  }

  const active = monitors.filter((m) => m.enabled);
  const down = active.filter((m) => m.status === 'down');
  const up = active.filter((m) => m.status === 'up');
  const waiting = active.length - down.length - up.length;
  const lastChecked = Math.max(0, ...active.map((m) => m.last_checked ?? 0));
  const tone = down.length ? 'down' : active.length === 0 ? 'off' : up.length === 0 ? 'unknown' : 'up';
  const headline =
    tone === 'down' ? `${down.length} ${down.length === 1 ? 'monitor' : 'monitors'} down`
    : tone === 'off' ? 'All monitors are disabled'
    : tone === 'unknown' ? 'Waiting for the first probes'
    : 'All systems operational';

  return (
    <div className="page page--uptime">
      {head}
      {poll.error && <ErrorStrip message={`Last poll failed: ${poll.error}`} onRetry={poll.reload} />}
      {actionError && <ErrorStrip message={actionError} />}

      <div className="ana-gap">
        <section className={`up-banner up-banner--${tone}`} role="status">
          <span className="up-banner__mark" aria-hidden="true">
            {tone === 'up' ? <Icon name="check" size={15} /> : tone === 'down' ? <Icon name="alert" size={15} /> : <Icon name="clock" size={15} />}
          </span>
          <div className="up-banner__text">
            <strong>{headline}</strong>
            <span>
              {tone === 'down' ? `${down.map((m) => m.name).join(', ')} · ` : ''}
              {up.length} of {active.length} up
              {waiting > 0 ? ` · ${waiting} pending` : ''}
              {monitors.length > active.length ? ` · ${monitors.length - active.length} disabled` : ''}
              {lastChecked > 0 ? ` · last probe ${formatAgo(lastChecked)}` : ''}
            </span>
          </div>
        </section>

        <section className="panel up-list">
          <div className="up-row up-row--head" aria-hidden="true">
            <span>Status</span>
            <span>Monitor</span>
            <span className="up-num">Last</span>
            <span className="up-num">24 h</span>
            <span className="up-num">7 d</span>
            <span className="up-num">30 d</span>
            <span className="up-num">Avg 24 h</span>
            <span>Last 24 hours</span>
            <span />
          </div>
          <ul>
            {monitors.map((m) => {
              const state = m.enabled ? m.status : 'unknown';
              const isSel = m.id === selectedId;
              return (
                <li key={m.id} className={`up-item${isSel ? ' is-selected' : ''}${m.enabled ? '' : ' is-disabled'}`}>
                  <div
                    className="up-row"
                    role="button"
                    tabIndex={0}
                    aria-expanded={isSel}
                    aria-label={`${m.name}: ${m.enabled ? STATUS_WORD[m.status] : 'disabled'}. Show details`}
                    onClick={() => select(isSel ? null : m.id)}
                    onKeyDown={(e) => {
                      if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) {
                        e.preventDefault();
                        select(isSel ? null : m.id);
                      }
                    }}
                  >
                    <span className={`status status--${state}`}>
                      <i aria-hidden="true" />
                      {m.enabled ? STATUS_WORD[m.status] : 'Off'}
                    </span>
                    <span className="up-name">
                      <strong title={m.name}>
                        {m.name}
                        {m.notify && (
                          <span
                            className={`up-bell${alerting.has(m.id) ? ' up-bell--firing' : ''}`}
                            title={alerting.has(m.id) ? 'Down: a notification has been sent' : m.notify.channels.length ? `Notifies ${m.notify.channels.length} ${m.notify.channels.length === 1 ? 'channel' : 'channels'} after ${m.notify.after_failures} failed ${m.notify.after_failures === 1 ? 'check' : 'checks'}` : 'Raises an alert when down, but no channel is picked yet'}
                          >
                            <Icon name="bell" size={12} />
                          </span>
                        )}
                      </strong>
                      <span title={m.url}>{m.url}</span>
                    </span>
                    <span className="up-num" title={m.last_checked ? `Checked ${formatAgo(m.last_checked)}` : 'Not checked yet'}>{ms(m.last_latency_ms)}</span>
                    <Pct value={m.uptime_24h} />
                    <Pct value={m.uptime_7d} />
                    <Pct value={m.uptime_30d} />
                    <span className="up-num up-num--dim">{ms(m.avg_latency_24h)}</span>
                    <span className="up-bars"><UptimeBars bars={m.bars ?? []} height={24} /></span>
                    {canEdit && <span className="up-actions" onClick={(e) => e.stopPropagation()} onKeyDown={(e) => e.stopPropagation()}>
                      <span title={m.enabled ? 'Disable probing' : 'Enable probing'}>
                        <Toggle checked={m.enabled} onChange={(v) => void toggle(m, v)} label="" />
                      </span>
                      <Menu
                        trigger={({ toggle: t, open }) => (
                          <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={t} aria-label={`Actions for ${m.name}`} aria-haspopup="menu">
                            <Icon name="more" />
                          </button>
                        )}
                        items={[
                          { label: 'Edit…', icon: 'edit', onSelect: () => setEditing({ monitor: m }) },
                          { label: m.notify ? 'Change who is notified…' : 'Notify when down…', icon: 'bell', onSelect: () => setEditing({ monitor: m }) },
                          ...(m.notify ? [{ label: 'Alert history', icon: 'clock', onSelect: () => navigate(`/alerts/${encodeURIComponent(`monitor-${m.id}`)}`) }] : []),
                          { label: m.enabled ? 'Disable' : 'Enable', icon: m.enabled ? 'pause' : 'play', onSelect: () => void toggle(m, !m.enabled) },
                          { label: 'Delete…', icon: 'trash', danger: true, divider: true, onSelect: () => setDeleting(m) },
                        ]}
                      />
                    </span>}
                  </div>
                  {m.enabled && m.status === 'down' && m.last_error && (
                    <div className="up-err" title={m.last_error}>
                      <Icon name="alert" size={12} /> <span>{m.last_error}</span> <em>· checked {formatAgo(m.last_checked)}</em>
                    </div>
                  )}
                </li>
              );
            })}
          </ul>
        </section>

        {selected ? (
          <Detail key={selected.id} monitor={selected} onClose={() => select(null)} onEdit={() => setEditing({ monitor: selected })} />
        ) : (
          <p className="ana-hint up-pick"><Icon name="uptime" size={13} /> <span>Select a monitor to chart its latency, success rate and recent failures over the time range above.</span></p>
        )}
      </div>
      {dialogs}
    </div>
  );
}

function Pct({ value }: { value: number | null | undefined }) {
  const tone = value === null || value === undefined ? ' up-num--dim' : value < 0.95 ? ' up-num--bad' : value < 0.999 ? ' up-num--warn' : '';
  return <span className={`up-num${tone}`}>{formatRatio(value, value !== null && value !== undefined && value < 1 ? 2 : 0)}</span>;
}

function FirstRun({ onCreate }: { onCreate: (name?: string) => void }) {
  const canEdit = useCan('editor');
  // Probe history can outlive its monitor (or be seeded): offer those names.
  const history = useAsync((signal) => getValues({ dataset: 'checks', field: 'monitor', limit: 8 }, signal), []);
  const names = (history.data?.values ?? []).map((v) => String(v.value ?? '')).filter(Boolean);
  return (
    <section className="up-first">
      <span className="up-first__mark" aria-hidden="true"><Icon name="uptime" size={20} /></span>
      <h2>No monitors yet</h2>
      <p>
        A monitor requests a URL on a schedule from this server and records whether it answered, how fast, and with which status.
        Every probe also lands in the <code>checks</code> dataset, so it can be charted and queried like anything else.
      </p>
      {canEdit ? (
        <button type="button" className="btn btn--primary" onClick={() => onCreate()}>
          <Icon name="plus" size={14} /> Create your first monitor
        </button>
      ) : (
        <p>Editors and admins can create monitors.</p>
      )}
      {canEdit && names.length > 0 && (
        <div className="up-first__history">
          <span>Probe history already exists for</span>
          {names.map((n) => (
            <button key={n} type="button" className="tag" title={`Create a monitor named “${n}”. It continues this history`} onClick={() => onCreate(n)}>{n}</button>
          ))}
        </div>
      )}
    </section>
  );
}

function DeleteDialog({ monitor, onClose, onDeleted }: { monitor: Monitor; onClose: () => void; onDeleted: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async () => {
    setBusy(true);
    setError(null);
    try {
      await deleteMonitor(monitor.id);
      onDeleted();
    } catch (e) {
      setError(errorMessage(e));
      setBusy(false);
    }
  };
  return (
    <Modal
      size="sm"
      title="Delete monitor"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--danger" disabled={busy} onClick={() => void run()}>{busy ? 'Deleting…' : 'Delete monitor'}</button>
        </>
      }
    >
      <div className="stack">
        <p>Stop probing <strong>{monitor.name}</strong> and remove it from the list?</p>
        <p className="field__hint">Probes already recorded stay in the <code>checks</code> dataset.</p>
        {error && <ErrorStrip message={error} />}
      </div>
    </Modal>
  );
}

const FAIL_COLUMNS: DataColumn[] = [
  { key: 'ts', label: 'When', mono: true, align: 'left', width: 170, render: (v) => formatDateTime(v as number) },
  { key: 'status', label: 'Status', mono: true, align: 'left', width: 80, render: (v) => (v === null || v === undefined || v === 0 ? '–' : String(v)) },
  { key: 'latency_ms', label: 'Took', align: 'right', width: 90, render: (v) => ms(v as number | null) },
  { key: 'error', label: 'Error', mono: true },
];

function Detail({ monitor, onClose, onEdit }: { monitor: Monitor; onClose: () => void; onEdit: () => void }) {
  const zoom = useTime((s) => s.zoom);
  const zoomOut = useTime((s) => s.zoomOut);
  // Values with spaces must be quoted: monitor:"Public API"
  const filter = `monitor:${quoteValue(monitor.name)}`;
  const queries = useMemo<Query[]>(
    () => [
      {
        id: 'up-latency',
        shape: 'timeseries',
        filter,
        series: [
          { key: 'a', dataset: 'checks', agg: 'avg', field: 'latency_ms', label: 'Average' },
          { key: 'b', dataset: 'checks', agg: 'p95', field: 'latency_ms', label: 'p95' },
        ],
      },
      {
        id: 'up-success',
        shape: 'timeseries',
        filter,
        series: [{ key: 'a', dataset: 'checks', agg: 'avg', field: 'ok' }],
        formulas: [{ expr: 'a * 100', label: 'Success rate' }],
      },
    ],
    [filter],
  );
  // One batch for both charts, re-sent on every time tick.
  const batch = useOnTick((win, signal) => postQuery({ from: win.from, to: win.to, interval: 'auto', tz_offset_min: tzOffsetMin(), queries }, signal), [filter]);
  const results = useMemo(() => new Map((batch.data?.results ?? []).map((r) => [r.id, r])), [batch.data]);
  const failed = useOnTick(
    (win, signal) => postRows({ dataset: 'checks', from: win.from, to: win.to, filter: `ok:0 ${filter}`, limit: 100, columns: ['ts', 'status', 'latency_ms', 'error'] }, signal),
    [filter],
  );

  // /api/rows may ignore `columns`; map by name so the table is right either way.
  const failRows = useMemo(() => {
    const d = failed.data;
    if (!d) return [];
    const idx = FAIL_COLUMNS.map((c) => d.columns.indexOf(c.key));
    return d.rows.map((r) => idx.map((i) => (i >= 0 ? r[i] : null)));
  }, [failed.data]);

  useEffect(() => {
    document.getElementById('up-detail')?.scrollIntoView({ block: 'nearest', behavior: 'smooth' });
  }, []);

  const chart = (id: string, unit: 'ms' | '%') => {
    const r = results.get(id);
    if (!r && batch.error) return <ErrorState message={batch.error} onRetry={batch.reload} />;
    // A success rate reads against the whole 0–100 scale, not against its own minimum.
    const display = unit === '%' ? { style: 'line' as const, unit, y_min: 0, y_max: 100 } : { style: 'line' as const, unit };
    return <ResultView viz="timeseries" result={r} display={display} onZoom={zoom} onZoomOut={zoomOut} />;
  };
  const metaOf = (id: string) => {
    const r = results.get(id);
    return r && r.error === undefined ? r.meta : undefined;
  };

  const canEdit = useCan('editor');

  return (
    <section className="panel up-detail" id="up-detail">
      <header className="panel__head">
        <h2 className="panel__title">{monitor.name}</h2>
        <span className="panel__sub up-detail__sub">
          <a href={monitor.url} target="_blank" rel="noreferrer noopener">{monitor.url}</a> · every {every(monitor.interval_s)} · timeout {formatDuration(monitor.timeout_ms)} · expects {monitor.expect_status}
        </span>
        <span className="ana-head-spacer" />
        <LatencyBadge ms={batch.data?.ms} stale={batch.loading} />
        {canEdit && <button type="button" className="btn btn--sm" onClick={onEdit}><Icon name="edit" size={13} /> Edit</button>}
        <button type="button" className="iconbtn" onClick={onClose} aria-label="Close details"><Icon name="x" /></button>
      </header>
      {batch.error && batch.data && <div className="up-detail__strip"><ErrorStrip message={`Refresh failed: ${batch.error}`} onRetry={batch.reload} /></div>}
      <div className="up-charts">
        <div className="up-chart">
          <h3>Latency <LatencyBadge ms={metaOf('up-latency')?.ms} source={metaOf('up-latency')?.source} rows={metaOf('up-latency')?.rows} /></h3>
          <div className="up-chart__plot">{chart('up-latency', 'ms')}</div>
        </div>
        <div className="up-chart">
          <h3>Success rate <LatencyBadge ms={metaOf('up-success')?.ms} source={metaOf('up-success')?.source} rows={metaOf('up-success')?.rows} /></h3>
          <div className="up-chart__plot">{chart('up-success', '%')}</div>
        </div>
      </div>
      <div className="up-fails">
        <h3>
          Recent failed checks
          <span className="panel__sub">{failed.data ? `${failRows.length}${failed.data.next ? '+' : ''} in this window` : ''}</span>
          <LatencyBadge ms={failed.data?.ms} stale={failed.loading} />
        </h3>
        {failed.error && !failed.data ? (
          <ErrorState compact message={failed.error} onRetry={failed.reload} />
        ) : !failed.data ? (
          <Loading />
        ) : (
          <div className="up-fails__table">
            <DataTable columns={FAIL_COLUMNS} rows={failRows} dense initialSort={{ index: 0, dir: 'desc' }} pageSize={50} emptyTitle="No failed checks in this window" />
          </div>
        )}
      </div>
    </section>
  );
}
