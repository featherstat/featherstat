// SQL: read-only DuckDB over the raw tables. $from / $to are bound to the global range,
// $project / $source to the project and source chosen in the top bar.
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { postSql } from '../api/client';
import type { SqlResponse } from '../api/types';
import { DataTable } from '../components/DataTable';
import { Icon } from '../components/Icon';
import { SqlArea } from '../components/SqlArea';
import { LatencyBadge } from '../components/LatencyBadge';
import { Empty, ErrorState, Loading } from '../components/States';
import { formatAgo, formatWindow } from '../lib/format';
import { errorMessage, useLocalStorage, useSchema } from '../lib/hooks';
import { buildCatalog, CATALOG_SQL } from '../lib/sqlComplete';
import { download, toCsv } from '../lib/widgets';
import { ROLE_WORD, useAuth, useCanSql } from '../store/auth';
import { useScopeNow } from '../store/scope';
import { useTime } from '../store/time';

interface HistoryEntry {
  sql: string;
  at: number;
  ms?: number;
  rows?: number;
  error?: boolean;
}

const HISTORY_KEY = 'fs.sql.history';
const DRAFT_KEY = 'fs.sql.draft';
const MAX_HISTORY = 40;
const LIMITS = [100, 1000, 5000];
// Every table and column in the database, asked for once per visit to feed autocomplete.
// (The list of tables does not depend on the project.)
let tableRows: unknown[][] | null = null;
const STARTER = `select country, count(*) as n
from events
where ts >= $from and ts < $to
group by 1
order by 2 desc
limit 50`;

export default function SqlPage() {
  // The server refuses SQL below a certain role (FEATHERSTAT_SQL_ROLE): say so rather than
  // show an editor whose every run fails.
  const allowed = useCanSql();
  const need = useAuth((s) => s.me?.sql_role ?? 'editor');
  if (!allowed) {
    return (
      <div className="page">
        <Empty
          title="You do not have access to SQL"
          hint={`The SQL page is for people with the ${ROLE_WORD[need].toLowerCase()} role${need === 'admin' ? '' : ' or above'}, because SQL can read every table. Explore and the dashboards answer most questions without it; ask an admin if you need more.`}
        />
      </div>
    );
  }
  return <SqlEditor />;
}

function SqlEditor() {
  const { schema, error: schemaError, reload: reloadSchema } = useSchema();
  const [sql, setSql] = useLocalStorage<string>(DRAFT_KEY, STARTER);
  const [history, setHistory] = useLocalStorage<HistoryEntry[]>(HISTORY_KEY, []);
  const scope = useScopeNow();
  const [limit, setLimit] = useState(1000);
  const [result, setResult] = useState<SqlResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [ranWindow, setRanWindow] = useState<{ from: number; to: number } | null>(null);
  const [side, setSide] = useState<'schema' | 'history'>('schema');
  const [open, setOpen] = useState<Record<string, boolean>>({});
  const area = useRef<HTMLTextAreaElement>(null);
  const flight = useRef<AbortController | null>(null);
  const from = useTime((s) => s.from);
  const to = useTime((s) => s.to);
  const [extra, setExtra] = useState<unknown[][] | null>(tableRows);
  useEffect(() => {
    if (tableRows) return;
    const ac = new AbortController();
    postSql({ sql: CATALOG_SQL, limit: 5000 }, ac.signal)
      .then((r) => {
        tableRows = r.rows;
        setExtra(r.rows);
      })
      .catch(() => undefined); // autocomplete still knows the main tables
    return () => ac.abort();
  }, []);
  const catalog = useMemo(() => (schema ? buildCatalog(schema, extra ?? []) : null), [schema, extra]);

  const run = useCallback(async () => {
    const text = sql.trim();
    if (!text) return;
    flight.current?.abort();
    const ac = new AbortController();
    flight.current = ac;
    // Resolve a live relative range against the clock at the moment of running.
    useTime.getState().refresh();
    const win = { from: useTime.getState().from, to: useTime.getState().to };
    setRunning(true);
    setError(null);
    const remember = (e: Omit<HistoryEntry, 'sql' | 'at'>) =>
      setHistory((h) => [{ sql: text, at: Date.now(), ...e }, ...h.filter((x) => x.sql !== text)].slice(0, MAX_HISTORY));
    try {
      const res = await postSql({ sql: text, from: win.from, to: win.to, limit }, ac.signal);
      if (ac.signal.aborted) return;
      setResult(res);
      setRanWindow(win);
      remember({ ms: res.ms, rows: res.rows?.length ?? 0 });
    } catch (e) {
      if (ac.signal.aborted) return;
      setError(errorMessage(e));
      remember({ error: true });
    } finally {
      if (flight.current === ac) {
        flight.current = null;
        setRunning(false);
      }
    }
  }, [sql, limit, setHistory]);

  useEffect(() => () => flight.current?.abort(), []);

  const insert = (text: string) => {
    const el = area.current;
    if (!el) return;
    const start = el.selectionStart ?? sql.length;
    const end = el.selectionEnd ?? sql.length;
    setSql(sql.slice(0, start) + text + sql.slice(end));
    requestAnimationFrame(() => {
      el.focus();
      el.setSelectionRange(start + text.length, start + text.length);
    });
  };

  const isMac = typeof navigator !== 'undefined' && /Mac|iPhone|iPad/.test(navigator.platform);
  const columns = (result?.columns ?? []).map((c) => ({ key: c.name, label: c.name, type: c.type.toLowerCase(), mono: true }));

  return (
    <div className="page page--sql">
      <header className="page__head">
        <div>
          <h1 className="page__title">SQL</h1>
          <p className="page__sub">
            Read-only DuckDB. <code>$from</code> / <code>$to</code> are the global range in epoch ms. <code>$project</code> / <code>$source</code> are the project and source chosen in the top bar, or <code>NULL</code> for all: <code>where ($project is null or site = $project)</code>. In the tables the project is the column <code>site</code> and the source is <code>origin</code>; <code>ts</code> is a BIGINT (<code>epoch_ms(ts)</code> makes a timestamp). Suggestions appear as you type; <kbd>Ctrl</kbd> <kbd>Space</kbd> asks for them.
          </p>
        </div>
      </header>

      <div className="sql">
        <aside className="panel sql__side">
          <div className="sql__tabs" role="tablist">
            <button type="button" role="tab" aria-selected={side === 'schema'} className={side === 'schema' ? 'is-on' : ''} onClick={() => setSide('schema')}>Schema</button>
            <button type="button" role="tab" aria-selected={side === 'history'} className={side === 'history' ? 'is-on' : ''} onClick={() => setSide('history')}>
              History{history.length ? ` ${history.length}` : ''}
            </button>
          </div>
          <div className="sql__sidebody">
            {side === 'schema' ? (
              schema ? (
                <ul className="tree">
                  {schema.datasets.map((d) => {
                    const isOpen = open[d.name] ?? schema.datasets.length <= 2;
                    return (
                      <li key={d.name}>
                        <div className="tree__head">
                          <button type="button" className="tree__toggle" aria-expanded={isOpen} onClick={() => setOpen((o) => ({ ...o, [d.name]: !isOpen }))}>
                            <Icon name="chevron" size={12} className={isOpen ? '' : 'is-closed'} />
                            <span className="tree__name">{d.name}</span>
                            <span className="tree__count">{d.fields.length + 1}</span>
                          </button>
                          <button type="button" className="tree__ins" onClick={() => insert(d.name)} title={`Insert "${d.name}"`}>insert</button>
                        </div>
                        {isOpen && (
                          <ul className="tree__fields">
                            <li><button type="button" onClick={() => insert('ts')} title="Insert"><span>ts</span><em>bigint ms</em></button></li>
                            {d.fields.map((f) => (
                              <li key={f.name}>
                                <button type="button" onClick={() => insert(f.name)} title={`${f.label}: click to insert`}>
                                  <span>{f.name}</span>
                                  <em>{f.type}</em>
                                </button>
                              </li>
                            ))}
                            {d.json_field && (
                              <li><button type="button" onClick={() => insert(d.json_field!)} title="Free-form JSON"><span>{d.json_field}</span><em>json</em></button></li>
                            )}
                          </ul>
                        )}
                      </li>
                    );
                  })}
                </ul>
              ) : schemaError ? (
                <ErrorState compact message={schemaError} onRetry={reloadSchema} />
              ) : (
                <Loading label="Loading schema" />
              )
            ) : history.length === 0 ? (
              <Empty title="No history yet" hint="Queries you run are kept in this browser." />
            ) : (
              <>
                <ul className="sqlhist">
                  {history.map((h) => (
                    <li key={h.at + h.sql}>
                      <button type="button" onClick={() => setSql(h.sql)} title={h.sql}>
                        <code>{h.sql.replace(/\s+/g, ' ')}</code>
                        <span className="sqlhist__meta">
                          {formatAgo(h.at)}
                          {h.error ? ' · failed' : h.rows !== undefined ? ` · ${h.rows.toLocaleString('en-US')} rows` : ''}
                          {h.ms !== undefined ? ` · ${h.ms.toFixed(1)} ms` : ''}
                        </span>
                      </button>
                    </li>
                  ))}
                </ul>
                <button type="button" className="btn btn--sm btn--ghost sqlhist__clear" onClick={() => setHistory([])}>Clear history</button>
              </>
            )}
          </div>
        </aside>

        <div className="sql__main">
          <section className="panel sql__editor">
            <SqlArea value={sql} onChange={setSql} onRun={() => void run()} catalog={catalog} range={{ from, to }} areaRef={area} />
            <div className="sql__bar">
              <button type="button" className="btn btn--primary" onClick={() => void run()} disabled={running || !sql.trim()}>
                <Icon name="play" size={13} /> {running ? 'Running…' : 'Run'} <kbd>{isMac ? '⌘' : 'Ctrl'} ↵</kbd>
              </button>
              <label className="inline-field">
                <span>Row limit</span>
                <select className="select" value={limit} onChange={(e) => setLimit(Number(e.target.value))}>
                  {LIMITS.map((l) => <option key={l} value={l}>{l.toLocaleString('en-US')}</option>)}
                </select>
              </label>
              <span className="sql__bind" title="Bound to $from and $to when you run">
                <code>$from</code>–<code>$to</code> = {formatWindow(from, to)}
              </span>
              <span className="sql__bind" title="Bound to $project and $source when you run. Choose them in the top bar." data-testid="sql-scope">
                <code>$project</code> = {scope.project ? `'${scope.project.slug}'` : 'NULL'}{scope.project ? <> · <code>$source</code> = {scope.source ? `'${scope.source.slug}'` : 'NULL'}</> : null}
              </span>
            </div>
          </section>

          <section className="panel sql__result">
            <header className="panel__head">
              <h2 className="panel__title">Result</h2>
              {result && (
                <span className="panel__sub">
                  {result.rows.length.toLocaleString('en-US')} row{result.rows.length === 1 ? '' : 's'} · {result.columns.length} column{result.columns.length === 1 ? '' : 's'}
                  {result.truncated ? ' · truncated at the row limit' : ''}
                  {ranWindow ? ` · ${formatWindow(ranWindow.from, ranWindow.to)}` : ''}
                </span>
              )}
              <span className="widget__spacer" />
              {result && <LatencyBadge ms={result.ms} stale={running} />}
              {result && result.rows.length > 0 && (
                <button type="button" className="btn btn--sm" onClick={() => download('query.csv', toCsv(result.columns.map((c) => c.name), result.rows), 'text/csv')}>
                  <Icon name="download" size={13} /> CSV
                </button>
              )}
            </header>
            <div className={`sql__rows${running && result ? ' is-refreshing' : ''}`}>
              {error ? (
                <ErrorState message={error} onRetry={() => void run()} />
              ) : !result ? (
                running ? <Loading label="Running" /> : <Empty title="Run a query" hint={`${isMac ? '⌘' : 'Ctrl'} + Enter runs the editor's contents.`} />
              ) : (
                <DataTable columns={columns} rows={result.rows} numbered dense emptyTitle="The query returned no rows" />
              )}
            </div>
          </section>
        </div>
      </div>
    </div>
  );
}
