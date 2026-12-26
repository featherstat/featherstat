// Settings → Servers (admins): the nodes of the cluster this server is part of, as the one
// that leads sees them. The page always talks to the leader, whichever node was opened.
import { getHealth } from '../../api/client';
import type { ClusterNode } from '../../api/types';
import { ErrorState, Loading } from '../../components/States';
import { formatDuration } from '../../lib/format';
import { usePoll } from '../../lib/hooks';
import { Notice } from './bits';

function state(n: ClusterNode): { word: string; ok: boolean } {
  if (n.leader) return { word: 'Leads', ok: true };
  if (n.up === false) return { word: 'Not reachable', ok: false };
  if (!n.voter) return { word: 'Joining', ok: false };
  return { word: 'Ready to take over', ok: true };
}

export default function ServersSection() {
  const health = usePoll((signal) => getHealth(signal), 2000);
  if (!health.data) {
    return <section className="panel set__state">{health.error ? <ErrorState message={health.error} onRetry={health.reload} /> : <Loading label="Loading servers" />}</section>;
  }
  const c = health.data.cluster;
  if (!c?.nodes) {
    return (
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">One server</h3>
            <p className="set-text">If it stops, nothing is recorded until it is back. With three servers, another one takes over by itself. The guide is docs/CLUSTER.md.</p>
          </div>
        </div>
      </section>
    );
  }
  const nodes = [...c.nodes].sort((a, b) => a.addr.localeCompare(b.addr, 'en', { numeric: true }));
  const ready = nodes.filter((n) => state(n).ok).length;
  const spare = ready - (Math.floor(c.expected / 2) + 1);
  return (
    <div className="set-stack">
      {spare < 1 && (
        <Notice tone="warn">
          {ready} of {c.expected} servers are ready. {spare === 0 ? 'If one more stops, the others cannot take over until one is back.' : 'The cluster is still being put together.'}
        </Notice>
      )}
      <section className="panel set-card">
        <div className="set-card__head">
          <div>
            <h3 className="set-card__title">{ready} of {c.expected} ready</h3>
            <p className="set-text">Every server has a full copy of the data. What is acknowledged is on at least {Math.floor(c.expected / 2) + 1} of them.</p>
          </div>
        </div>
        <table className="list">
          <thead>
            <tr>
              <th>Server</th>
              <th style={{ width: 170 }}>State</th>
              <th className="is-right" style={{ width: 130 }}>Changes behind</th>
              <th className="is-right" style={{ width: 130 }}>Last contact</th>
            </tr>
          </thead>
          <tbody>
            {nodes.map((n) => {
              const s = state(n);
              return (
                <tr key={n.id}>
                  <td><span className="list__title">{n.addr}</span></td>
                  <td><span className={`set-node ${s.ok ? 'is-ok' : 'is-bad'}`}>{s.word}</span></td>
                  <td className="is-num is-right">{(n.behind ?? 0).toLocaleString('en-US')}</td>
                  <td className="is-num is-right is-dim">{n.leader ? '–' : n.seen_ms == null ? 'no contact' : `${formatDuration(n.seen_ms)} ago`}</td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </section>
    </div>
  );
}
