// Performance: how fast /api/query has been answering since the server started.
// Polls GET /api/perf every 2 s (not while the tab is hidden).
import { useEffect, useMemo, useRef, useState } from 'react';
import { getPerf } from '../api/client';
import { Histogram, type HistogramBucket } from '../components/charts/Histogram';
import { Sparkline } from '../components/charts/Sparkline';
import { DataTable, type DataColumn } from '../components/DataTable';
import { LatencyBadge, SLOW_MS } from '../components/LatencyBadge';
import { Empty, ErrorState, ErrorStrip, Loading } from '../components/States';
import { formatDateTime, formatLatency, formatNumber, formatShort } from '../lib/format';
import { usePoll } from '../lib/hooks';

const POLL_MS = 2000;
const HISTORY = 90; // three minutes of polls

export default function PerformancePage() {
  const { data, error, loading, reload } = usePoll((signal) => getPerf(signal), POLL_MS);
  const [history, setHistory] = useState<{ p50: number; p95: number; p99: number }[]>([]);
  const last = useRef<unknown>(null);

  useEffect(() => {
    if (!data || last.current === data) return;
    last.current = data;
    setHistory((h) => [...h, { p50: data.p50, p95: data.p95, p99: data.p99 }].slice(-HISTORY));
  }, [data]);

  const buckets = useMemo<HistogramBucket[]>(() => {
    const hist = data?.hist ?? [];
    return hist.map((b, i) => {
      const lo = i === 0 ? 0 : hist[i - 1].le;
      const open = !Number.isFinite(b.le) || b.le === null;
      return {
        label: open ? `>${formatNumber(lo)}` : formatNumber(b.le),
        count: b.count,
        title: open ? `slower than ${formatNumber(lo)} ms` : `${formatNumber(lo)} – ${formatNumber(b.le)} ms`,
        warn: open || b.le > SLOW_MS,
      };
    });
  }, [data]);
  const thresholdIndex = useMemo(() => {
    const i = (data?.hist ?? []).findIndex((b) => !Number.isFinite(b.le) || b.le > SLOW_MS);
    return i > 0 ? i : undefined;
  }, [data]);

  const sourceCols: DataColumn[] = [
    { key: 'source', label: 'Answered from', mono: true },
    { key: 'count', label: 'Queries', align: 'right', render: (v) => (v as number).toLocaleString('en-US') },
    {
      key: 'share',
      label: 'Share',
      sortable: false,
      render: (v) => (
        <span className="sharebar" title={`${((v as number) * 100).toFixed(1)}%`}>
          <i style={{ width: `${Math.max(1, (v as number) * 100)}%` }} />
          <span>{((v as number) * 100).toFixed(1)}%</span>
        </span>
      ),
    },
    { key: 'p50', label: 'p50', align: 'right', render: (v) => <LatencyBadge ms={v as number} /> },
    { key: 'p95', label: 'p95', align: 'right', render: (v) => <LatencyBadge ms={v as number} /> },
  ];
  const slowCols: DataColumn[] = [
    { key: 'at', label: 'When', mono: true, render: (v) => formatDateTime(v as number) },
    { key: 'ms', label: 'Took', align: 'right', render: (v) => <LatencyBadge ms={v as number} /> },
    { key: 'source', label: 'Source', mono: true },
    { key: 'summary', label: 'Query', mono: true },
  ];

  if (error && !data) {
    return (
      <div className="page">
        <Head />
        <ErrorState message={error} onRetry={reload} />
      </div>
    );
  }
  if (!data) return <div className="page"><Head />{loading ? <Loading /> : <Empty />}</div>;

  const total = data.count || 0;
  const under = data.under_10ms ?? 0;
  const bySource = data.by_source ?? [];
  const slow = data.slow ?? [];

  return (
    <div className="page page--perf">
      <Head />
      {error && <ErrorStrip message={`Last poll failed: ${error}`} onRetry={reload} />}

      <div className="perf__top">
        <section className="panel perf__hero">
          <span className="perf__hero-label">Queries answered in under {SLOW_MS} ms</span>
          <span className={`perf__hero-value${total > 0 && under < 0.95 ? ' is-warn' : ''}`}>
            {total > 0 ? (under * 100).toFixed(under >= 0.9995 || under === 0 ? 0 : 1) : '–'}
            <small>%</small>
          </span>
          <div className="meter" role="img" aria-label={`${(under * 100).toFixed(1)}% under ${SLOW_MS} ms`}>
            <i style={{ width: `${Math.max(0, Math.min(100, under * 100))}%` }} />
          </div>
          <span className="perf__hero-sub">
            {total.toLocaleString('en-US')} {total === 1 ? 'query' : 'queries'} since the server started
            {total > 0 && under < 1 ? ` · ${formatShort(Math.round(total * (1 - under)))} slower` : ''}
          </span>
        </section>

        {(['p50', 'p95', 'p99'] as const).map((k) => (
          <section className="panel perf__tile" key={k}>
            <span className="perf__tile-label">{k}</span>
            <span className={`perf__tile-value${data[k] > SLOW_MS ? ' is-warn' : ''}`}>{total > 0 ? formatLatency(data[k]) : '–'}</span>
            <Sparkline className="perf__tile-spark" values={history.map((h) => h[k])} height={28} color={data[k] > SLOW_MS ? 'var(--warn)' : 'var(--series-1)'} />
            <span className="perf__tile-sub">{k === 'p50' ? 'half of all queries are faster' : k === 'p95' ? '19 in 20 are faster' : '99 in 100 are faster'}</span>
          </section>
        ))}
      </div>

      <section className="panel">
        <header className="panel__head">
          <h2 className="panel__title">Latency distribution</h2>
          <span className="panel__sub">queries per bucket, upper bound in ms</span>
        </header>
        <div className="perf__histo">
          <Histogram buckets={buckets} thresholdIndex={thresholdIndex} thresholdLabel={`${SLOW_MS} ms`} />
        </div>
      </section>

      <div className="perf__tables">
        <section className="panel">
          <header className="panel__head">
            <h2 className="panel__title">By source</h2>
            <span className="panel__sub">how each answer was produced</span>
          </header>
          <DataTable
            columns={sourceCols}
            rows={bySource.map((s) => [s.source, s.count, total > 0 ? s.count / total : 0, s.p50, s.p95])}
            initialSort={{ index: 1, dir: 'desc' }}
            dense
            emptyTitle="No queries measured yet"
          />
        </section>
        <section className="panel">
          <header className="panel__head">
            <h2 className="panel__title">Slowest queries</h2>
            <span className="panel__sub">{slow.length ? `${slow.length} recorded` : 'none recorded'}</span>
          </header>
          <DataTable columns={slowCols} rows={slow.map((s) => [s.at, s.ms, s.source, s.summary])} initialSort={{ index: 1, dir: 'desc' }} dense emptyTitle="Nothing slow so far" />
        </section>
      </div>
    </div>
  );
}

function Head() {
  return (
    <header className="page__head">
      <div>
        <h1 className="page__title">Performance</h1>
        <p className="page__sub">Server-side latency of <code>/api/query</code> answers since start · refreshes every {POLL_MS / 1000} s</p>
      </div>
    </header>
  );
}
