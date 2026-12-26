// One alert rule: where it stands, the value against its threshold over the global
// time range, each group's state, and the history of changes and notifications.
import { useState } from 'react';
import { Link, useNavigate, useParams } from 'react-router-dom';
import { deleteAlert, getAlert, listChannels, updateAlert } from '../api/client';
import { AlertPreviewChart, StateBadge } from '../components/AlertBits';
import { AlertForm } from '../components/AlertForm';
import { AlertHistory } from '../components/AlertHistory';
import { Icon } from '../components/Icon';
import { ProjectTag } from '../components/ProjectBits';
import { Menu } from '../components/Overlay';
import { ErrorState, ErrorStrip, Loading } from '../components/States';
import { CHANNEL_ICON, conditionText, describeRule, fmtValue, groupText, opLabel, shownState, spell, STATE_HINT } from '../lib/alerts';
import { formatAgo, formatDateTime } from '../lib/format';
import { errorMessage, useAsync, usePoll } from '../lib/hooks';
import { useCan } from '../store/auth';
import { useTime } from '../store/time';
import { DeleteDialog, mutedUntilText, muteItems } from './AlertsPage';
import '../components/analysis.css';
import './UptimePage.css';
import './AlertsPage.css';

export default function AlertDetailPage() {
  const canEdit = useCan('editor');
  const { id = '' } = useParams();
  const navigate = useNavigate();
  const poll = usePoll((signal) => getAlert(id, signal), 5000, [id]);
  const channels = useAsync((signal) => listChannels(signal), []);
  const from = useTime((s) => s.from);
  const to = useTime((s) => s.to);
  const tick = useTime((s) => s.tick);
  const zoom = useTime((s) => s.zoom);
  const zoomOut = useTime((s) => s.zoomOut);
  const [editing, setEditing] = useState(false);
  const [deleting, setDeleting] = useState(false);
  const [actionError, setActionError] = useState<string | null>(null);

  const back = <Link className="backlink" to="/alerts"><Icon name="back" size={13} /> All alerts</Link>;
  const rule = poll.data;
  if (!rule) {
    return (
      <div className="page page--alerts">
        {back}
        <section className="panel ana-state al-detail__state">
          {poll.error ? <ErrorState message={poll.error === 'no such alert' ? 'This alert does not exist (it may have been deleted).' : poll.error} onRetry={poll.reload} /> : <Loading label="Loading alert" />}
        </section>
      </div>
    );
  }

  const st = shownState(rule);
  const run = (fn: () => Promise<unknown>, what: string) => {
    setActionError(null);
    fn().then(poll.reload, (e) => setActionError(`Could not ${what}: ${errorMessage(e)}`));
  };
  const groups = rule.groups ?? [];
  const grouped = !!rule.query.group_by?.length;
  const sent = rule.channels.map((cid) => channels.data?.channels.find((c) => c.id === cid)).filter((c) => !!c);
  const tooShort = to - from < rule.window_s * 2000;

  return (
    <div className="page page--alerts">
      {back}
      <header className="page__head al-detail__head">
        <div>
          <h1 className="page__title">
            {rule.name}
            <StateBadge state={st} level={rule.status.level} muted={rule.status.muted} />
            {rule.monitor_id && <span className="tag tag--static">Uptime monitor</span>}
            <ProjectTag project={rule.project} source={rule.source} title="This rule watches this project only" />
          </h1>
          <p className="page__sub">{describeRule(rule)} · checked every {spell(rule.interval_s)}</p>
        </div>
        {canEdit && <div className="page__actions">
          <Menu
            align="end"
            trigger={({ toggle, open }) => (
              <button type="button" className={`btn${open ? ' is-open' : ''}`} onClick={toggle} aria-haspopup="menu">
                <Icon name={rule.status.muted ? 'bellOff' : 'bell'} size={14} /> {rule.status.muted ? 'Muted' : 'Mute'} <Icon name="chevron" size={12} />
              </button>
            )}
            items={muteItems(rule, run)}
          />
          {rule.monitor_id ? (
            <Link className="btn" to={`/uptime?m=${encodeURIComponent(rule.monitor_id)}`}><Icon name="uptime" size={14} /> Change on the Uptime page</Link>
          ) : (
            <>
              <button type="button" className="btn" onClick={() => run(() => updateAlert(rule.id, { enabled: !rule.enabled }), rule.enabled ? 'pause it' : 'resume it')}>
                <Icon name={rule.enabled ? 'pause' : 'play'} size={14} /> {rule.enabled ? 'Pause' : 'Resume'}
              </button>
              <button type="button" className="btn" onClick={() => setEditing(true)}><Icon name="edit" size={14} /> Edit</button>
              <button type="button" className="iconbtn iconbtn--bordered" onClick={() => setDeleting(true)} aria-label="Delete alert" title="Delete alert"><Icon name="trash" /></button>
            </>
          )}
        </div>}
      </header>

      {poll.error && <ErrorStrip message={`Last refresh failed: ${poll.error}`} onRetry={poll.reload} />}
      {actionError && <ErrorStrip message={actionError} />}
      {rule.status.error && <ErrorStrip message={`The last evaluation failed, so the state below may be out of date: ${rule.status.error}`} />}

      <div className="ana-gap">
        <section className="al-facts">
          <div className={`al-fact al-fact--${st}`}>
            <span className="al-fact__label">Now</span>
            <span className="al-fact__value">{st === 'paused' ? 'Paused' : fmtValue(rule.status.value)}</span>
            <span className="al-fact__sub">
              {st === 'paused' ? STATE_HINT.paused : grouped && groups.length > 0
                ? `${groupText(rule.status.group) || 'worst group'} · ${rule.status.firing} of ${groups.length} firing`
                : rule.status.since ? `${STATE_HINT[rule.status.state].replace(/\.$/, '')} since ${formatAgo(rule.status.since)}` : STATE_HINT[rule.status.state]}
            </span>
          </div>
          <div className="al-fact">
            <span className="al-fact__label">Alert when</span>
            <span className="al-fact__value">{conditionText(rule.condition)}</span>
            <span className="al-fact__sub">
              value {opLabel(rule.condition.op)} {fmtValue(rule.condition.threshold)}
              {rule.condition.warning !== null && rule.condition.warning !== undefined ? ` · warning at ${fmtValue(rule.condition.warning)}` : ''}
              {rule.for_s > 0 ? ` · for ${spell(rule.for_s)}` : ''}
            </span>
          </div>
          <div className="al-fact">
            <span className="al-fact__label">Notifies</span>
            <span className="al-fact__value al-fact__value--text">
              {rule.channels.length === 0 ? 'Nobody' : sent.length === 0 ? `${rule.channels.length} ${rule.channels.length === 1 ? 'channel' : 'channels'}` : sent.map((c) => (
                <span key={c!.id} className="al-row__chan"><Icon name={CHANNEL_ICON[c!.type]} size={13} /> {c!.name}</span>
              ))}
            </span>
            <span className="al-fact__sub">
              {rule.status.muted ? mutedUntilText(rule.muted_until) : rule.channels.length === 0 ? 'Shown here only. Edit the alert to pick a channel.' : `${rule.severity} · ${rule.renotify_min > 0 ? `reminds every ${spell(rule.renotify_min * 60)}` : 'once when it fires, once when it is resolved'}`}
            </span>
          </div>
          <div className="al-fact">
            <span className="al-fact__label">Last checked</span>
            <span className="al-fact__value al-fact__value--text">{rule.status.last_eval ? formatAgo(rule.status.last_eval) : rule.enabled ? 'Not yet' : '–'}</span>
            <span className="al-fact__sub">{rule.status.last_eval ? `took ${(rule.status.eval_ms ?? 0).toFixed(1)} ms · no data: ${rule.no_data === 'ok' ? 'treated as fine' : rule.no_data === 'alert' ? 'treated as a breach' : 'keeps the state'}` : 'Waiting for the first evaluation'}</span>
          </div>
        </section>

        <section className="panel al-chart">
          <header className="panel__head">
            <h2 className="panel__title">Value and threshold</h2>
            <span className="panel__sub">over the time range above · marked where the alert would be firing</span>
          </header>
          <div className="al-chart__body">
            <AlertPreviewChart rule={rule} from={from} to={to} tick={tick} onZoom={zoom} onZoomOut={zoomOut} skip={tooShort ? 'Pick a longer time range than the evaluation window to see the chart.' : null} />
          </div>
        </section>

        {grouped && (
          <section className="panel al-list">
            <header className="panel__head">
              <h2 className="panel__title">Groups</h2>
              <span className="panel__sub">each {rule.query.group_by?.join(' / ')} is judged on its own</span>
            </header>
            {groups.length === 0 ? (
              <p className="al-list__none is-dim">{rule.status.last_eval ? 'The query returned no groups in the last window.' : 'Waiting for the first evaluation.'}</p>
            ) : (
              <table className="list">
                <thead>
                  <tr><th style={{ width: 104 }}>State</th><th>{rule.query.group_by?.join(', ')}</th><th className="is-right">Value now</th><th>Since</th></tr>
                </thead>
                <tbody>
                  {groups.slice(0, 100).map((g) => (
                    <tr key={g.group_key}>
                      <td><StateBadge state={g.state} level={g.level} /></td>
                      <td>{Object.values(g.group).map((v) => v || '(none)').join(', ')}</td>
                      <td className="is-right is-num">{fmtValue(g.value)}</td>
                      <td className="is-dim" title={formatDateTime(g.since)}>{formatAgo(g.since)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            )}
            {groups.length > 100 && <p className="al-list__none is-dim">Showing 100 of {groups.length} groups, firing first.</p>}
          </section>
        )}

        <section className="panel al-panel">
          <header className="panel__head">
            <h2 className="panel__title">History</h2>
            <span className="panel__sub">state changes and the notifications sent for them</span>
          </header>
          <AlertHistory ruleId={rule.id} />
        </section>
      </div>

      {editing && (
        <AlertForm
          rule={rule}
          onClose={() => setEditing(false)}
          onSaved={() => {
            setEditing(false);
            poll.reload();
          }}
        />
      )}
      {deleting && (
        <DeleteDialog
          title="Delete alert"
          name={rule.name}
          note="Its history stays in the log."
          onClose={() => setDeleting(false)}
          run={() => deleteAlert(rule.id)}
          onDone={() => navigate('/alerts')}
        />
      )}
    </div>
  );
}
