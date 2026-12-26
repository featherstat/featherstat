// Monitor status rows from GET /api/monitors.
import type { Monitor } from '../api/types';
import { UptimeBars } from '../components/charts/UptimeBars';
import { Empty } from '../components/States';
import { formatAgo, formatDuration, formatRatio } from '../lib/format';

const STATUS_WORD: Record<Monitor['status'], string> = { up: 'Up', down: 'Down', unknown: 'Unknown' };

export function UptimeView({ monitors }: { monitors: Monitor[] }) {
  if (!monitors.length) return <Empty title="No monitors" hint="Create one on the Uptime page." />;
  return (
    <ul className="uptime">
      {monitors.map((m) => (
        <li key={m.id} className={`uptime__row${m.enabled ? '' : ' is-disabled'}`}>
          <div className="uptime__head">
            <span className={`status status--${m.enabled ? m.status : 'unknown'}`}>
              <i aria-hidden="true" />
              {m.enabled ? STATUS_WORD[m.status] : 'Off'}
            </span>
            <span className="uptime__name" title={m.url}>{m.name}</span>
            <span className="uptime__stat" title="Uptime, last 24 hours">{formatRatio(m.uptime_24h, 2)}</span>
            <span className="uptime__stat uptime__stat--dim" title="Last probe latency">
              {m.last_latency_ms !== null && m.last_latency_ms !== undefined ? formatDuration(m.last_latency_ms) : '–'}
            </span>
          </div>
          <UptimeBars bars={m.bars ?? []} />
          {m.status === 'down' && m.last_error && (
            <div className="uptime__err" title={m.last_error}>{m.last_error} · checked {formatAgo(m.last_checked)}</div>
          )}
        </li>
      ))}
    </ul>
  );
}
