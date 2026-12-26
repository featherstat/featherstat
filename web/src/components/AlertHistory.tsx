// The log of what alerts did: state changes and the notifications sent for them,
// newest first, with delivery failures spelled out (GET /api/alerts/history).
import { useEffect, useState } from 'react';
import { Link } from 'react-router-dom';
import { getAlertHistory } from '../api/client';
import type { AlertHistoryItem } from '../api/types';
import { fmtValue, groupText, STATE_WORD } from '../lib/alerts';
import { formatAgo, formatDateTime } from '../lib/format';
import { errorMessage, usePoll } from '../lib/hooks';
import { Icon } from './Icon';
import { Empty, ErrorState, Loading } from './States';

const word = (s: string | undefined): string => STATE_WORD[(s ?? 'ok') as keyof typeof STATE_WORD] ?? s ?? '';

const EVENT_WORD: Record<string, string> = { firing: 'Firing notice', resolved: 'Resolved notice', reminder: 'Reminder', test: 'Test message' };

function What({ h }: { h: AlertHistoryItem }) {
  if (h.kind === 'transition') {
    const resolved = h.from === 'firing' && h.to !== 'firing';
    const tone = h.to === 'firing' ? (h.level === 'warning' ? 'warn' : 'crit') : h.to === 'pending' ? 'warn' : resolved ? 'good' : 'dim';
    return (
      <span className={`al-ev al-ev--${tone}`}>
        <i aria-hidden="true" />
        <b>{resolved ? 'Resolved' : h.to === 'firing' ? (h.level === 'warning' ? 'Firing (warning)' : 'Firing') : h.to === 'pending' ? 'Pending' : word(h.to)}</b>
        <span className="al-ev__from">was {word(h.from).toLowerCase()}</span>
      </span>
    );
  }
  return (
    <span className={`al-ev al-ev--${h.ok ? 'sent' : 'failed'}`}>
      <Icon name={h.ok ? 'send' : 'alert'} size={13} />
      <b>{h.ok ? `${EVENT_WORD[h.event ?? ''] ?? 'Notice'} sent` : `${EVENT_WORD[h.event ?? ''] ?? 'Notice'} not delivered`}</b>
    </span>
  );
}

function Detail({ h }: { h: AlertHistoryItem }) {
  if (h.kind === 'transition') {
    if (h.value === null || h.value === undefined) return <span className="al-hist__dim">no data</span>;
    return (
      <span>
        value <b className="al-hist__num">{fmtValue(h.value)}</b>
        {(h.to === 'firing' || h.to === 'pending') && h.threshold !== undefined && <span className="al-hist__dim"> · threshold {fmtValue(h.threshold)}</span>}
      </span>
    );
  }
  return (
    <span>
      to <b>{h.channel_name || 'a deleted channel'}</b>
      {h.ok
        ? (h.attempts ?? 1) > 1 && <span className="al-hist__dim"> · after {h.attempts} attempts</span>
        : <span className="al-hist__err"> · {h.error ?? 'failed'}{(h.attempts ?? 1) > 1 ? ` (${h.attempts} attempts)` : ''}</span>}
    </span>
  );
}

export interface AlertHistoryProps {
  /** Only this rule's entries; omit for everything. */
  ruleId?: string;
  pageSize?: number;
}

export function AlertHistory({ ruleId, pageSize = 50 }: AlertHistoryProps) {
  const first = usePoll((signal) => getAlertHistory({ rule: ruleId, limit: pageSize }, signal), 10_000, [ruleId, pageSize]);
  const [older, setOlder] = useState<AlertHistoryItem[]>([]);
  const [cursor, setCursor] = useState<string | null | undefined>(undefined);
  const [busy, setBusy] = useState(false);
  const [moreError, setMoreError] = useState<string | null>(null);
  useEffect(() => {
    setOlder([]);
    setCursor(undefined);
  }, [ruleId]);

  if (!first.data) return first.error ? <ErrorState compact message={first.error} onRetry={first.reload} /> : <Loading />;
  const head = first.data.history;
  const seen = new Set(head.map((h) => h.id));
  const rows = [...head, ...older.filter((h) => !seen.has(h.id))];
  const next = cursor === undefined ? first.data.next : cursor;
  if (rows.length === 0) {
    return <Empty title="Nothing has happened yet" hint={ruleId ? 'State changes and notifications for this alert will be listed here.' : 'When an alert changes state or a notification is sent, it is listed here.'} />;
  }
  const more = async () => {
    if (!next) return;
    setBusy(true);
    setMoreError(null);
    try {
      const page = await getAlertHistory({ rule: ruleId, limit: pageSize, before: next });
      setOlder((o) => [...o, ...page.history]);
      setCursor(page.next);
    } catch (e) {
      setMoreError(errorMessage(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <div className="al-hist">
      <table className="list al-hist__table">
        <thead>
          <tr>
            <th style={{ width: 150 }}>When</th>
            {!ruleId && <th>Alert</th>}
            <th>What happened</th>
            <th>Details</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((h) => {
            const g = groupText(h.group);
            return (
              <tr key={h.id} className={h.kind === 'notification' ? 'al-hist__sub' : undefined}>
                <td className="is-dim" title={formatDateTime(h.ts)}>{Date.now() - h.ts < 86_400_000 ? formatAgo(h.ts) : formatDateTime(h.ts, false)}</td>
                {!ruleId && (
                  <td>
                    {h.rule_id ? <Link to={`/alerts/${encodeURIComponent(h.rule_id)}`}>{h.rule_name}</Link> : <span className="al-hist__dim">{h.rule_name}</span>}
                    {g && <span className="al-hist__group">{g}</span>}
                  </td>
                )}
                <td><What h={h} />{ruleId && g && <span className="al-hist__group">{g}</span>}</td>
                <td><Detail h={h} /></td>
              </tr>
            );
          })}
        </tbody>
      </table>
      {moreError && <ErrorState compact message={moreError} onRetry={() => void more()} />}
      {next && <button type="button" className="btn btn--sm al-hist__more" disabled={busy} onClick={() => void more()}>{busy ? 'Loading…' : 'Show older'}</button>}
    </div>
  );
}
