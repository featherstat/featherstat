// Renders one /api/query result as a given visualisation. Shared by dashboard
// widgets, the widget editor preview and Explore.
import { useMemo } from 'react';
import type { Query, QueryResult, ScalarResult, TableResult, TimeseriesResult, Unit, WidgetDisplay } from '../api/types';
import { delta, formatValue } from '../lib/format';
import { useSchema } from '../lib/hooks';
import { useStableSlots } from '../lib/palette';
import { seriesId, seriesName, tableGroupLabel, tableValueColumns } from '../lib/widgets';
import { BarList } from './charts/BarList';
import { Donut } from './charts/Donut';
import { Sparkline } from './charts/Sparkline';
import { TimeSeriesChart } from './charts/TimeSeriesChart';
import { WorldMap } from './charts/WorldMap';
import { DataTable, type DataColumn } from './DataTable';
import { Empty, ErrorState, Loading } from './States';

export type ResultViz = 'timeseries' | 'value' | 'toplist' | 'table' | 'pie' | 'geomap';

export const VIZ_SHAPE: Record<ResultViz, 'timeseries' | 'scalar' | 'table'> = {
  timeseries: 'timeseries', value: 'scalar', toplist: 'table', table: 'table', pie: 'table', geomap: 'table',
};

export interface ResultViewProps {
  viz: ResultViz;
  result: QueryResult | undefined;
  /** `value` only: a timeseries result drawn as a sparkline behind the number. */
  spark?: QueryResult;
  display?: WidgetDisplay;
  /** The query that was asked, when known: tells counts from measures and names the group columns. */
  query?: Query;
  onZoom?: (from: number, to: number) => void;
  onZoomOut?: () => void;
  /** Smaller type for small tiles. */
  compact?: boolean;
}

export function ResultView({ viz, result, spark, display, query, onZoom, onZoomOut, compact }: ResultViewProps) {
  if (!result) return <Loading />;
  if (result.error !== undefined) return <ErrorState message={result.error} />;
  if (result.shape !== VIZ_SHAPE[viz]) return <Loading />;
  switch (result.shape) {
    case 'timeseries':
      return <TimeseriesView result={result} display={display} onZoom={onZoom} onZoomOut={onZoomOut} />;
    case 'scalar':
      return <ValueView result={result} spark={spark} display={display} compact={compact} />;
    case 'table':
      return <TableView viz={viz} result={result} display={display} query={query} />;
    default:
      return <Empty />;
  }
}

function TimeseriesView({ result, display, onZoom, onZoomOut }: { result: TimeseriesResult; display?: WidgetDisplay; onZoom?: ResultViewProps['onZoom']; onZoomOut?: () => void }) {
  const ids = useMemo(() => result.series.map(seriesId), [result.series]);
  const slotOf = useStableSlots(ids);
  const multi = useMemo(() => new Set(result.series.map((s) => s.key)).size > 1, [result.series]);
  const series = useMemo(
    () => result.series.map((s, i) => ({ id: ids[i], name: seriesName(s, multi), values: s.values, total: s.total, slot: slotOf(ids[i]) })),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [result.series, ids, multi],
  );
  const compare = useMemo(() => result.compare?.series.map((s) => s.values), [result.compare]);
  return (
    <TimeSeriesChart
      times={result.times}
      series={series}
      compare={compare}
      intervalMs={result.interval}
      style={display?.style ?? 'line'}
      stacked={!!display?.stacked}
      unit={display?.unit ?? ''}
      decimals={display?.decimals}
      yMin={display?.y_min}
      yMax={display?.y_max}
      onZoom={onZoom}
      onZoomOut={onZoomOut}
    />
  );
}

function ValueView({ result, spark, display, compact }: { result: ScalarResult; spark?: QueryResult; display?: WidgetDisplay; compact?: boolean }) {
  const [first, ...rest] = result.values;
  if (!first) return <Empty />;
  const unit = display?.unit ?? '';
  const d = delta(first.value, first.prev);
  const sparkSeries = spark && spark.error === undefined && spark.shape === 'timeseries' ? spark.series[0]?.values : undefined;
  const hasSpark = !!sparkSeries && sparkSeries.length > 1;
  // A rise is good unless the widget says a decrease is (`invert`: latency, error rate, bounce rate).
  const tone = !d || d.dir === 'flat' ? '' : (d.dir === 'up') !== !!display?.invert ? ' delta--good' : ' delta--bad';
  return (
    <div className={`bignum${compact ? ' bignum--compact' : ''}${hasSpark ? ' bignum--spark' : ''}`}>
      <div className="bignum__main">
        <span className="bignum__value">{formatValue(first.value, unit === '' ? 'short' : unit, display?.decimals)}</span>
        {d && (
          <span className={`delta delta--${d.dir}${tone} bignum__delta`} title={`Previous period: ${formatValue(first.prev, unit, display?.decimals)}`}>
            {d.text}
          </span>
        )}
      </div>
      <div className="bignum__label">
        {first.label || first.key}
        {first.prev !== undefined && <span className="bignum__prev"> · was {formatValue(first.prev, unit === '' ? 'short' : unit, display?.decimals)}</span>}
      </div>
      {rest.length > 0 && (
        <dl className="bignum__rest">
          {rest.slice(0, 4).map((v) => (
            <div key={v.key}>
              <dt>{v.label || v.key}</dt>
              <dd>{formatValue(v.value, unit === '' ? 'short' : unit, display?.decimals)}</dd>
            </div>
          ))}
        </dl>
      )}
      {hasSpark && <Sparkline className="bignum__spark" values={sparkSeries ?? []} height="auto" />}
    </div>
  );
}

/** Aggregations whose answer is a whole number: `decimals` is meant for the measures beside them. */
const WHOLE = new Set(['count', 'uniq']);

function TableView({ viz, result, display, query }: { viz: ResultViz; result: TableResult; display?: WidgetDisplay; query?: Query }) {
  const unit = display?.unit ?? '';
  const decimals = display?.decimals;
  const perColumn = display?.columns;
  const valueCols = useMemo(() => tableValueColumns(result), [result]);
  const v0 = valueCols[0];
  const { schema } = useSchema();

  /** How one value column prints: its own override, else the widget's unit/decimals (never decimals on a count). */
  const formatOf = useMemo(() => {
    const aggOf = new Map((query?.series ?? []).map((s) => [s.key, s.agg]));
    return (name: string): { unit: Unit; decimals: number | null | undefined } => {
      const own = perColumn?.[name];
      const whole = WHOLE.has(aggOf.get(name) ?? '');
      return {
        unit: own?.unit ?? unit,
        decimals: own && 'decimals' in own ? own.decimals : whole ? null : decimals,
      };
    };
  }, [query, perColumn, unit, decimals]);

  /** `entry_path` → "Entry page", from the schema of the dataset being asked. */
  const groupLabel = useMemo(() => {
    const names = new Set((query?.series ?? []).map((s) => s.dataset));
    const sets = (schema?.datasets ?? []).filter((d) => !names.size || names.has(d.name));
    return (field: string): string => {
      for (const d of sets) {
        const f = d.fields.find((x) => x.name === field);
        if (f?.label) return f.label;
        if (d.json_field && field.startsWith(`${d.json_field}.`)) return field.slice(d.json_field.length + 1);
      }
      return field;
    };
  }, [schema, query]);

  const columns = useMemo<DataColumn[]>(
    () =>
      result.columns.map((c, ci) => {
        if (c.kind !== 'value') return { key: c.name, label: c.label || groupLabel(c.name) };
        const vi = valueCols.indexOf(ci);
        const f = formatOf(c.name);
        return {
          key: c.name,
          label: c.label || c.name,
          align: 'right',
          render: (v, _row, ri) => {
            const num = typeof v === 'number' ? v : null;
            const prev = result.compare_rows?.[ri]?.[vi];
            const d = prev !== undefined ? delta(num, prev) : null;
            return (
              <>
                {d && d.dir !== 'flat' && <span className={`delta delta--${d.dir}`}>{d.text}</span>} {formatValue(num, f.unit, f.decimals)}
              </>
            );
          },
        };
      }),
    [result, valueCols, formatOf, groupLabel],
  );

  if (viz === 'table') return <DataTable columns={columns} rows={result.rows} dense emptyTitle="No data in this window" />;

  if (v0 === undefined) return <Empty title="No value column" hint="This visualisation needs at least one series." />;
  const items = result.rows.map((r, i) => ({
    label: tableGroupLabel(result, r),
    value: typeof r[v0] === 'number' ? (r[v0] as number) : null,
    prev: result.compare_rows ? (result.compare_rows[i]?.[0] ?? null) : undefined,
  }));
  const valueLabel = result.columns[v0].label || result.columns[v0].name;
  const f0 = formatOf(result.columns[v0].name);

  if (viz === 'toplist') return <BarList items={items} unit={f0.unit} decimals={f0.decimals} />;
  if (viz === 'pie') return <Donut slices={items.map((i) => ({ label: i.label, value: i.value ?? 0 }))} unit={f0.unit} decimals={f0.decimals} centerLabel={valueLabel} />;

  // geomap: the country code is the group column called `country`, else the first group column.
  const gi = Math.max(0, result.columns.findIndex((c) => c.kind === 'group' && c.name === 'country'));
  return (
    <WorldMap
      data={result.rows.filter((r) => typeof r[gi] === 'string' && typeof r[v0] === 'number').map((r) => ({ code: r[gi] as string, value: r[v0] as number }))}
      unit={f0.unit}
      decimals={f0.decimals}
      label={valueLabel}
    />
  );
}
