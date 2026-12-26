// The inside of a widget, for every widget type. Query-backed types are handed their
// result by the dashboard's batch; funnel / uptime / stream fetch for themselves.
import { useEffect, useMemo } from 'react';
import { listMonitors, postFunnel } from '../api/client';
import type { QueryResult, Widget } from '../api/types';
import { FunnelChart } from '../components/charts/FunnelChart';
import { ResultView, type ResultViz } from '../components/ResultView';
import { Empty, ErrorState, Loading } from '../components/States';
import { useOnTick } from '../lib/hooks';
import { applyVarsToFunnel, applyVarsToStream, type VarValues } from '../lib/vars';
import { isFunnel, isQuery, isStream, widgetDef } from '../lib/widgets';
import { useTime } from '../store/time';
import { NoteView } from './NoteView';
import { StreamView } from './StreamView';
import { UptimeView } from './UptimeView';

export interface WidgetBodyProps {
  widget: Widget;
  vars: VarValues;
  /** Batch answer for query-backed widgets. */
  result?: QueryResult;
  /** Sparkline answer for `value` widgets. */
  spark?: QueryResult;
  /** Transport error of the batch, shown when there is no answer to fall back on. */
  batchError?: string | null;
  /** Reports the latency of answers this body fetched itself (funnel). */
  onLatency?: (ms: number | null) => void;
  compact?: boolean;
}

export function WidgetBody({ widget, vars, result, spark, batchError, onLatency, compact }: WidgetBodyProps) {
  const def = widgetDef(widget.type);
  const zoom = useTime((s) => s.zoom);
  const zoomOut = useTime((s) => s.zoomOut);

  switch (def.kind) {
    case 'query':
      if (!isQuery(widget.query) || !widget.query.series.length) return <Empty title="No query" hint="Edit this widget to choose what to measure." />;
      if (!result && batchError) return <ErrorState message={batchError} />;
      return (
        <ResultView
          viz={widget.type as ResultViz}
          result={result}
          spark={spark}
          display={widget.display}
          query={widget.query}
          onZoom={zoom}
          onZoomOut={zoomOut}
          compact={compact}
        />
      );
    case 'funnel':
      return <FunnelBody widget={widget} vars={vars} onLatency={onLatency} />;
    case 'stream': {
      if (!isStream(widget.query)) return <Empty title="No stream" hint="Edit this widget to choose a dataset." />;
      const s = applyVarsToStream(widget.query, vars);
      return <StreamView dataset={s.dataset} filter={s.filter ?? ''} />;
    }
    case 'monitors':
      return <UptimeBody />;
    default:
      return <NoteView text={widget.display?.text ?? ''} />;
  }
}

function FunnelBody({ widget, vars, onLatency }: Pick<WidgetBodyProps, 'widget' | 'vars' | 'onLatency'>) {
  const spec = useMemo(() => (isFunnel(widget.query) ? applyVarsToFunnel(widget.query, vars) : null), [widget.query, vars]);
  // The server wants 2 to 8 steps; fewer is a widget still being written, not an error.
  const usable = !!spec && spec.steps.filter((s) => s.filter.trim()).length >= 2;
  const { data, error, loading, reload } = useOnTick(
    async (win, signal) => {
      if (!spec || !usable) return null;
      return postFunnel({ ...spec, steps: spec.steps.filter((s) => s.filter.trim()), group_by: spec.group_by || null, from: win.from, to: win.to }, signal);
    },
    [spec, usable],
  );
  useEffect(() => onLatency?.(data?.ms ?? null), [data, onLatency]);
  if (!usable) return <Empty title="A funnel needs two steps" hint="Edit this widget and give at least two steps a filter." />;
  if (error && !data) return <ErrorState message={error} onRetry={reload} />;
  if (!data) return loading ? <Loading /> : <Empty />;
  return <FunnelChart steps={data.steps} />;
}

function UptimeBody() {
  const { data, error, loading, reload } = useOnTick((_win, signal) => listMonitors(signal), []);
  if (error && !data) return <ErrorState message={error} onRetry={reload} />;
  if (!data) return loading ? <Loading /> : <Empty />;
  return <UptimeView monitors={data.monitors ?? []} />;
}
