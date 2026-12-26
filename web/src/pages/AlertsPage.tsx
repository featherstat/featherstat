// Alerts: the rules with their current state (polled every 5 s), the notification
// channels, and the history of what fired and who was told.
import { useMemo, useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router-dom';
import { deleteAlert, deleteChannel, getAlertSummary, listAlerts, listChannels, muteAlert, testChannel, unmuteAlert, updateAlert } from '../api/client';
import type { AlertRule, AlertRuleInput, Channel, ChannelTestResult } from '../api/types';
import { StateBadge } from '../components/AlertBits';
import { AlertForm } from '../components/AlertForm';
import { AlertHistory } from '../components/AlertHistory';
import { ChannelForm } from '../components/ChannelForm';
import { Icon } from '../components/Icon';
import { ProjectTag } from '../components/ProjectBits';
import { Menu, Modal, Segmented, type MenuItem } from '../components/Overlay';
import { ErrorState, ErrorStrip, Loading } from '../components/States';
import {
  CHANNEL_ICON, CHANNEL_WORD, conditionText, describeRule, fmtValue, groupText, shownState, sortRules, STATE_WORD, TEMPLATES, type ShownState,
} from '../lib/alerts';
import { formatAgo, formatDateTime } from '../lib/format';
import { errorMessage, usePoll } from '../lib/hooks';
import { useCan } from '../store/auth';
import { useScopeNow } from '../store/scope';
import '../components/analysis.css';
import './UptimePage.css';
import './AlertsPage.css';

const POLL_MS = 5000;
type Tab = 'rules' | 'channels' | 'history';
type Editing = { rule: AlertRule | null; initial?: AlertRuleInput } | null;

/** The mute choices, shared with the detail page. */
export function muteItems(rule: AlertRule, run: (fn: () => Promise<unknown>, what: string) => void): MenuItem[] {
  if (rule.status.muted) return [{ label: 'Unmute', icon: 'bell', onSelect: () => run(() => unmuteAlert(rule.id), `unmute ${rule.name}`) }];
  const m = (label: string, minutes?: number): MenuItem => ({ label, icon: 'bellOff', onSelect: () => run(() => muteAlert(rule.id, minutes), `mute ${rule.name}`) });
  return [m('Mute for 1 hour', 60), m('Mute for 4 hours', 240), m('Mute for 1 day', 1440), m('Mute until I unmute it')];
}

export function mutedUntilText(until: number | null): string {
  if (!until) return '';
  return until > Date.now() + 365 * 86_400_000 ? 'Muted until you unmute it' : `Muted until ${formatDateTime(until, false)}`;
}

export default function AlertsPage() {
  const [params, setParams] = useSearchParams();
  const tab: Tab = params.get('tab') === 'channels' ? 'channels' : params.get('tab') === 'history' ? 'history' : 'rules';
  const setTab = (t: Tab) =>
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        if (t === 'rules') next.delete('tab');
        else next.set('tab', t);
        return next;
      },
      { replace: true },
    );
  const rules = usePoll((signal) => listAlerts(signal), POLL_MS);
  const channels = usePoll((signal) => listChannels(signal), 15_000);
  const [editing, setEditing] = useState<Editing>(null);
  const [channelEditing, setChannelEditing] = useState<{ channel: Channel | null } | null>(null);
  const navigate = useNavigate();

  const nRules = rules.data?.alerts.length;
  const nChannels = channels.data?.channels.length;

  const canEdit = useCan('editor');
  // with a project chosen: its rules, and the ones that watch all projects
  const scope = useScopeNow();

  return (
    <div className="page page--alerts">
      <header className="page__head">
        <div>
          <h1 className="page__title">Alerts</h1>
          <p className="page__sub">Rules that watch your data and tell you when something needs attention · status refreshes every {POLL_MS / 1000} s</p>
        </div>
        <div className="page__actions">
          <Segmented
            ariaLabel="Section"
            value={tab}
            onChange={setTab}
            options={[
              { value: 'rules', label: nRules === undefined ? 'Alerts' : `Alerts ${nRules}` },
              { value: 'channels', label: nChannels === undefined ? 'Channels' : `Channels ${nChannels}` },
              { value: 'history', label: 'History' },
            ]}
          />
          {!canEdit ? null : tab === 'channels' ? (
            <button type="button" className="btn btn--primary" onClick={() => setChannelEditing({ channel: null })}><Icon name="plus" size={14} /> New channel</button>
          ) : (
            <button type="button" className="btn btn--primary" onClick={() => setEditing({ rule: null })}><Icon name="plus" size={14} /> New alert</button>
          )}
        </div>
      </header>

      {tab === 'rules' && (
        !rules.data ? (
          <section className="panel ana-state">{rules.error ? <ErrorState message={rules.error} onRetry={rules.reload} /> : <Loading label="Loading alerts" />}</section>
        ) : (
          <>
            {rules.error && <ErrorStrip message={`Last refresh failed: ${rules.error}`} onRetry={rules.reload} />}
            <Rules
              rules={scope.project ? rules.data.alerts.filter((r) => !r.project || r.project === scope.project!.id) : rules.data.alerts}
              channels={channels.data?.channels ?? []}
              reload={rules.reload}
              onEdit={(rule) => setEditing({ rule })}
              onTemplate={(initial) => setEditing({ rule: null, initial })}
              onNew={() => setEditing({ rule: null })}
              onChannels={() => setTab('channels')}
            />
          </>
        )
      )}

      {tab === 'channels' && (
        !channels.data ? (
          <section className="panel ana-state">{channels.error ? <ErrorState message={channels.error} onRetry={channels.reload} /> : <Loading label="Loading channels" />}</section>
        ) : (
          <Channels
            channels={channels.data.channels}
            smtpConfigured={channels.data.smtp_configured}
            rules={rules.data?.alerts ?? []}
            reload={channels.reload}
            onEdit={(channel) => setChannelEditing({ channel })}
            onNew={() => setChannelEditing({ channel: null })}
          />
        )
      )}

      {tab === 'history' && (
        <section className="panel al-panel">
          <AlertHistory pageSize={100} />
        </section>
      )}

      {editing && (
        <AlertForm
          rule={editing.rule}
          initial={editing.initial}
          onClose={() => setEditing(null)}
          onSaved={(r) => {
            const created = !editing.rule;
            setEditing(null);
            rules.reload();
            if (created) navigate(`/alerts/${encodeURIComponent(r.id)}`);
          }}
        />
      )}
      {channelEditing && (
        <ChannelForm
          channel={channelEditing.channel}
          smtpConfigured={channels.data?.smtp_configured ?? false}
          onClose={() => setChannelEditing(null)}
          onSaved={() => {
            setChannelEditing(null);
            channels.reload();
          }}
        />
      )}
    </div>
  );
}

// ---------------------------------------------------------------------- rules

const FILTERS: { value: ShownState | 'all'; label: string }[] = [
  { value: 'all', label: 'All' },
  { value: 'firing', label: 'Firing' },
  { value: 'pending', label: 'Pending' },
  { value: 'ok', label: 'OK' },
  { value: 'no_data', label: 'No data' },
  { value: 'muted', label: 'Muted' },
  { value: 'paused', label: 'Paused' },
];

function Rules({ rules, channels, reload, onEdit, onTemplate, onNew, onChannels }: {
  rules: AlertRule[];
  channels: Channel[];
  reload: () => void;
  onEdit: (r: AlertRule) => void;
  onTemplate: (r: AlertRuleInput) => void;
  onNew: () => void;
  onChannels: () => void;
}) {
  const navigate = useNavigate();
  const [filter, setFilter] = useState<ShownState | 'all'>('all');
  const [deleting, setDeleting] = useState<AlertRule | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);
  const sorted = useMemo(() => sortRules(rules), [rules]);
  const counts = useMemo(() => {
    const c: Record<string, number> = { all: rules.length };
    for (const r of rules) c[shownState(r)] = (c[shownState(r)] ?? 0) + 1;
    return c;
  }, [rules]);

  const run = (fn: () => Promise<unknown>, what: string) => {
    setActionError(null);
    fn().then(reload, (e) => setActionError(`Could not ${what}: ${errorMessage(e)}`));
  };
  const canEdit = useCan('editor');

  if (rules.length === 0) {
    return canEdit ? (
      <FirstRun onTemplate={onTemplate} onNew={onNew} hasChannels={channels.length > 0} onChannels={onChannels} />
    ) : (
      <section className="up-first al-first">
        <span className="up-first__mark" aria-hidden="true"><Icon name="bell" size={20} /></span>
        <h2>No alerts yet</h2>
        <p>Nobody has set up an alert on this server. Editors and admins can create them.</p>
      </section>
    );
  }

  const firing = sorted.filter((r) => r.status.state === 'firing' && !r.status.muted);
  const pending = sorted.filter((r) => r.status.state === 'pending');
  const active = rules.filter((r) => r.enabled);
  const tone = firing.length ? 'down' : active.length === 0 ? 'off' : 'up';
  const shown = sorted.filter((r) => filter === 'all' || shownState(r) === filter);
  const silent = active.filter((r) => r.channels.length === 0).length;

  return (
    <div className="ana-gap">
      {actionError && <ErrorStrip message={actionError} />}
      <section className={`up-banner up-banner--${tone}`} role="status">
        <span className="up-banner__mark" aria-hidden="true">
          <Icon name={tone === 'up' ? 'check' : tone === 'down' ? 'alert' : 'pause'} size={15} />
        </span>
        <div className="up-banner__text">
          <strong>
            {tone === 'down'
              ? firing.length === 1 ? '1 alert is firing' : `${firing.length} alerts are firing`
              : tone === 'off' ? 'All alerts are paused'
              : 'Nothing is firing'}
          </strong>
          <span>
            {tone === 'down' ? `${firing.map((r) => (r.status.firing > 1 ? `${r.name} (${r.status.firing} groups)` : r.name)).join(', ')} · ` : ''}
            {active.length} {active.length === 1 ? 'rule' : 'rules'} watching
            {pending.length > 0 ? ` · ${pending.length} pending` : ''}
            {counts.muted ? ` · ${counts.muted} muted` : ''}
            {silent > 0 ? ` · ${silent} with no channel to notify` : ''}
          </span>
        </div>
      </section>

      <div className="al-filters" role="group" aria-label="Filter by state">
        {FILTERS.filter((f) => f.value === 'all' || counts[f.value] || f.value === filter).map((f) => (
          <button key={f.value} type="button" className={`tag${filter === f.value ? ' is-on' : ''}`} aria-pressed={filter === f.value} onClick={() => setFilter(f.value)}>
            {f.label} <span className="al-filters__n">{counts[f.value] ?? 0}</span>
          </button>
        ))}
      </div>

      <section className="panel al-list">
        <table className="list">
          <thead>
            <tr>
              <th style={{ width: 104 }}>State</th>
              <th>Alert</th>
              <th className="is-right" style={{ width: 240 }}>Value now</th>
              <th style={{ width: 120 }}>Last change</th>
              <th style={{ width: 210 }}>Notifies</th>
              <th className="list__menu" />
            </tr>
          </thead>
          <tbody>
            {shown.length === 0 && (
              <tr><td colSpan={6} className="is-dim al-list__none">No alerts are {STATE_WORD[filter as ShownState]?.toLowerCase() ?? 'in this state'} right now.</td></tr>
            )}
            {shown.map((r) => {
              const st = shownState(r);
              const names = r.channels.map((id) => channels.find((c) => c.id === id)).filter((c): c is Channel => !!c);
              const g = groupText(r.status.group);
              return (
                <tr key={r.id} className={`al-row al-row--${st}`} onClick={() => navigate(`/alerts/${encodeURIComponent(r.id)}`)}>
                  <td><StateBadge state={st} level={r.status.level} muted={r.status.muted} /></td>
                  <td>
                    <Link className="list__title" to={`/alerts/${encodeURIComponent(r.id)}`} onClick={(e) => e.stopPropagation()}>{r.name}</Link>
                    {r.monitor_id && <span className="tag tag--static al-row__tag">Uptime monitor</span>}
                    {r.project && <span className="al-row__tag"><ProjectTag project={r.project} source={r.source} title="This rule watches this project only" /></span>}
                    <span className="list__desc">
                      {r.status.error ? <span className="al-row__err"><Icon name="alert" size={12} /> Could not be evaluated: {r.status.error}</span> : describeRule(r)}
                    </span>
                  </td>
                  <td className="is-right is-num">
                    {st === 'paused' ? <span className="is-dim">–</span> : (
                      <>
                        <span className={`al-val al-val--${r.status.state === 'firing' ? (r.status.level === 'warning' ? 'warn' : 'crit') : r.status.state === 'pending' ? 'warn' : 'plain'}`}>{fmtValue(r.status.value)}</span>
                        <span className="al-val__of">{conditionText(r.condition)}</span>
                        {(g || r.status.groups > 1) && (
                          <span className="list__desc al-val__group">{g}{r.status.groups > 1 ? `${g ? ' · ' : ''}${r.status.firing > 0 ? `${r.status.firing} of ${r.status.groups} firing` : `${r.status.groups} groups`}` : ''}</span>
                        )}
                      </>
                    )}
                  </td>
                  <td className="is-dim" title={r.status.since ? formatDateTime(r.status.since) : undefined}>{r.status.since ? formatAgo(r.status.since) : '–'}</td>
                  <td>
                    {names.length === 0 ? <span className="al-row__nobody">Nobody</span> : (
                      <span className="al-row__chans">
                        {names.slice(0, 2).map((c) => <span key={c.id} className="al-row__chan" title={CHANNEL_WORD[c.type]}><Icon name={CHANNEL_ICON[c.type]} size={12} /> {c.name}</span>)}
                        {names.length > 2 && <span className="al-row__chan">+{names.length - 2}</span>}
                      </span>
                    )}
                    {r.status.muted && <span className="list__desc">{mutedUntilText(r.muted_until)}</span>}
                  </td>
                  <td className="list__menu" onClick={(e) => e.stopPropagation()}>
                    {canEdit && <Menu
                      trigger={({ toggle, open }) => (
                        <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={toggle} aria-label={`Actions for ${r.name}`} aria-haspopup="menu"><Icon name="more" /></button>
                      )}
                      items={[
                        ...(r.monitor_id
                          ? [{ label: 'Change on the Uptime page', icon: 'uptime', onSelect: () => navigate(`/uptime?m=${encodeURIComponent(r.monitor_id ?? '')}`) }]
                          : [
                              { label: 'Edit…', icon: 'edit', onSelect: () => onEdit(r) },
                              { label: r.enabled ? 'Pause' : 'Resume', icon: r.enabled ? 'pause' : 'play', onSelect: () => run(() => updateAlert(r.id, { enabled: !r.enabled }), `${r.enabled ? 'pause' : 'resume'} ${r.name}`) },
                            ]),
                        ...muteItems(r, run).map((it, i) => (i === 0 ? { ...it, divider: true } : it)),
                        ...(r.monitor_id ? [] : [{ label: 'Delete…', icon: 'trash', danger: true, divider: true, onSelect: () => setDeleting(r) }]),
                      ]}
                    />}
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>

      {canEdit && (
        <details className="al-more">
          <summary>Start from a template</summary>
          <TemplateGrid onPick={onTemplate} />
        </details>
      )}

      {deleting && (
        <DeleteDialog
          title="Delete alert"
          name={deleting.name}
          note="Its history stays in the log."
          onClose={() => setDeleting(null)}
          run={() => deleteAlert(deleting.id)}
          onDone={() => {
            setDeleting(null);
            reload();
          }}
        />
      )}
    </div>
  );
}

function TemplateGrid({ onPick }: { onPick: (r: AlertRuleInput) => void }) {
  return (
    <div className="al-templates">
      {TEMPLATES.map((t) => (
        <button key={t.id} type="button" className="al-template" onClick={() => onPick(structuredClone(t.rule))}>
          <span className="al-template__icon" aria-hidden="true"><Icon name={t.icon} size={16} /></span>
          <strong>{t.title}</strong>
          <span>{t.blurb}</span>
        </button>
      ))}
    </div>
  );
}

function FirstRun({ onTemplate, onNew, hasChannels, onChannels }: { onTemplate: (r: AlertRuleInput) => void; onNew: () => void; hasChannels: boolean; onChannels: () => void }) {
  return (
    <section className="up-first al-first">
      <span className="up-first__mark" aria-hidden="true"><Icon name="bell" size={20} /></span>
      <h2>No alerts yet</h2>
      <p>
        An alert watches a number (an error rate, a latency, how full a disk is, whether a monitor answers) and sends a message
        when it crosses a line you set, and again when it is back to normal. Pick a starting point, then adjust it and preview it on your own data.
      </p>
      <TemplateGrid onPick={onTemplate} />
      <div className="al-first__foot">
        <button type="button" className="btn" onClick={onNew}><Icon name="plus" size={14} /> Start from scratch</button>
        {!hasChannels && <button type="button" className="btn btn--ghost" onClick={onChannels}>Set up where notifications go first</button>}
      </div>
    </section>
  );
}

export function DeleteDialog({ title, name, note, onClose, run, onDone }: { title: string; name: string; note?: string; onClose: () => void; run: () => Promise<unknown>; onDone: () => void }) {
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
      size="sm"
      title={title}
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn--danger" disabled={busy} onClick={() => void go()}>{busy ? 'Deleting…' : 'Delete'}</button>
        </>
      }
    >
      <div className="stack">
        <p>Delete <strong>{name}</strong>?</p>
        {note && <p className="field__hint">{note}</p>}
        {error && <ErrorStrip message={error} />}
      </div>
    </Modal>
  );
}

// ------------------------------------------------------------------- channels

type TestState = { busy: true } | { busy: false; result: ChannelTestResult | null; error: string | null; at: number };

function Channels({ channels, smtpConfigured, rules, reload, onEdit, onNew }: {
  channels: Channel[];
  smtpConfigured: boolean;
  rules: AlertRule[];
  reload: () => void;
  onEdit: (c: Channel) => void;
  onNew: () => void;
}) {
  const [tests, setTests] = useState<Record<string, TestState>>({});
  const [deleting, setDeleting] = useState<Channel | null>(null);
  const summary = usePoll((signal) => getAlertSummary(signal), 15_000);
  const hb = summary.data?.heartbeat;
  const canEdit = useCan('editor');

  const test = async (c: Channel) => {
    setTests((t) => ({ ...t, [c.id]: { busy: true } }));
    try {
      const result = await testChannel(c.id);
      setTests((t) => ({ ...t, [c.id]: { busy: false, result, error: null, at: Date.now() } }));
    } catch (e) {
      setTests((t) => ({ ...t, [c.id]: { busy: false, result: null, error: errorMessage(e), at: Date.now() } }));
    }
    reload();
  };

  return (
    <div className="ana-gap">
      {channels.length === 0 ? (
        <section className="up-first al-first">
          <span className="up-first__mark" aria-hidden="true"><Icon name="send" size={20} /></span>
          <h2>No notification channels yet</h2>
          <p>A channel is a place alerts are sent to: a Slack channel, an email address, or any URL that accepts a webhook. {canEdit ? 'Add one, send it a test message, then pick it on your alerts and uptime monitors.' : 'Editors and admins can add them.'}</p>
          {canEdit && <button type="button" className="btn btn--primary" onClick={onNew}><Icon name="plus" size={14} /> Add a channel</button>}
        </section>
      ) : (
        <section className="panel al-list">
          <table className="list">
            <thead>
              <tr>
                <th style={{ width: 110 }}>Type</th>
                <th>Channel</th>
                <th>Last delivery</th>
                <th style={{ width: 90 }}>Used by</th>
                <th style={{ width: 150 }} />
                <th className="list__menu" />
              </tr>
            </thead>
            <tbody>
              {channels.map((c) => {
                const t = tests[c.id];
                const used = rules.filter((r) => r.channels.includes(c.id)).length;
                const last = c.last_delivery;
                return (
                  <tr key={c.id} className={c.enabled ? undefined : 'al-row--paused'}>
                    <td><span className="al-type"><Icon name={CHANNEL_ICON[c.type]} size={14} /> {CHANNEL_WORD[c.type]}</span></td>
                    <td>
                      <span className="list__title">{c.name}</span>
                      {!c.enabled && <span className="tag tag--static al-row__tag">Off</span>}
                      <span className="list__desc al-mono">{c.type === 'email' ? (c.to ?? []).join(', ') : c.url}</span>
                      {c.type === 'email' && !smtpConfigured && <span className="list__desc al-row__err"><Icon name="alert" size={12} /> No mail server is set up on this server yet</span>}
                    </td>
                    <td>
                      {t && !t.busy ? (
                        t.result?.ok
                          ? <span className="al-deliv al-deliv--ok" role="status"><Icon name="check" size={13} /> Test delivered in {Math.round(t.result.ms)} ms</span>
                          : <span className="al-deliv al-deliv--bad" role="alert"><Icon name="alert" size={13} /> Test failed: {t.result?.error ?? t.error}</span>
                      ) : !last ? (
                        <span className="is-dim">Nothing sent yet</span>
                      ) : last.ok ? (
                        <span className="al-deliv al-deliv--ok"><Icon name="check" size={13} /> Delivered {formatAgo(last.at)} <em>· {last.rule_name}</em></span>
                      ) : (
                        <span className="al-deliv al-deliv--bad" title={last.error ?? undefined}><Icon name="alert" size={13} /> Failed {formatAgo(last.at)}: {last.error} <em>· {last.rule_name}</em></span>
                      )}
                    </td>
                    <td className="is-dim">{used === 0 ? 'No alerts' : `${used} ${used === 1 ? 'alert' : 'alerts'}`}</td>
                    <td className="is-right">
                      {canEdit && <button type="button" className="btn btn--sm" disabled={t?.busy} onClick={() => void test(c)}>
                        <Icon name="send" size={13} /> {t?.busy ? 'Sending…' : 'Send test'}
                      </button>}
                    </td>
                    <td className="list__menu">
                      {canEdit && <Menu
                        trigger={({ toggle, open }) => (
                          <button type="button" className={`iconbtn${open ? ' is-open' : ''}`} onClick={toggle} aria-label={`Actions for ${c.name}`} aria-haspopup="menu"><Icon name="more" /></button>
                        )}
                        items={[
                          { label: 'Edit…', icon: 'edit', onSelect: () => onEdit(c) },
                          { label: 'Delete…', icon: 'trash', danger: true, divider: true, onSelect: () => setDeleting(c) },
                        ]}
                      />}
                    </td>
                  </tr>
                );
              })}
            </tbody>
          </table>
        </section>
      )}

      <section className="panel panel--pad al-hb">
        <span className={`al-hb__mark al-hb__mark--${!hb?.configured ? 'off' : hb.last_error ? 'bad' : 'ok'}`} aria-hidden="true"><Icon name="live" size={15} /></span>
        <div>
          <strong>Who watches Featherstat itself?</strong>
          {!hb ? (
            <p>Checking…</p>
          ) : !hb.configured ? (
            <p>
              If this server or its machine goes down, it cannot send alerts about anything, including itself. Start it with <code>FEATHERSTAT_HEARTBEAT_URL</code> set to a check-in address
              at an outside service: Featherstat requests it once a minute while healthy, and that service tells you when the requests stop.
            </p>
          ) : (
            <p>
              A heartbeat is sent to <code>{hb.url}</code> once a minute while this server is healthy.{' '}
              {hb.last_error
                ? <span className="al-row__err">Last attempt failed: {hb.last_error}.</span>
                : hb.last_ok ? `Last sent ${formatAgo(hb.last_ok)}.` : 'The first one goes out within a minute of starting.'}
            </p>
          )}
        </div>
      </section>

      {deleting && (
        <DeleteDialog
          title="Delete channel"
          name={deleting.name}
          note="Alerts and monitors that use it will stop notifying there."
          onClose={() => setDeleting(null)}
          run={() => deleteChannel(deleting.id)}
          onDone={() => {
            setDeleting(null);
            reload();
          }}
        />
      )}
    </div>
  );
}
