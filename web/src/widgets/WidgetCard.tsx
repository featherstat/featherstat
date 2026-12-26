// The frame around a widget: title bar (drag handle in edit mode), latency badge, menu.
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import type { QueryResult, Widget } from '../api/types';
import { Icon } from '../components/Icon';
import { LatencyBadge } from '../components/LatencyBadge';
import { Menu, type MenuItem } from '../components/Overlay';
import type { VarValues } from '../lib/vars';
import { widgetDef } from '../lib/widgets';
import { WidgetBody } from './WidgetBody';

export interface WidgetCardProps {
  widget: Widget;
  vars: VarValues;
  result?: QueryResult;
  spark?: QueryResult;
  batchError?: string | null;
  /** The widget's answer is being refreshed. */
  refreshing?: boolean;
  /** Edit mode: the title bar becomes a drag handle. */
  editing?: boolean;
  menu?: MenuItem[];
  /** Told when the card scrolls into or out of view (only visible widgets are queried). */
  onVisible?: (id: string, visible: boolean) => void;
  /** Extra controls in the title bar. */
  actions?: ReactNode;
}

export function WidgetCard({ widget, vars, result, spark, batchError, refreshing, editing, menu, onVisible, actions }: WidgetCardProps) {
  const ref = useRef<HTMLElement>(null);
  const [ownMs, setOwnMs] = useState<number | null>(null);
  const def = widgetDef(widget.type);

  useEffect(() => {
    const el = ref.current;
    if (!el || !onVisible) return;
    const io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) onVisible(widget.id, e.isIntersecting);
      },
      { rootMargin: '200px 0px' },
    );
    io.observe(el);
    return () => {
      io.disconnect();
      onVisible(widget.id, false);
    };
  }, [widget.id, onVisible]);

  const onLatency = useCallback((ms: number | null) => setOwnMs(ms), []);
  const meta = result && result.error === undefined ? result.meta : undefined;
  const ms = def.kind === 'query' ? meta?.ms : ownMs;

  return (
    <section ref={ref} className={`widget widget--${widget.type}${editing ? ' is-editing' : ''}`} aria-label={widget.title}>
      <header className={`widget__head${editing ? ' widget__drag' : ''}`}>
        {editing && <Icon name="grip" size={13} className="widget__grip" />}
        <h3 className="widget__title" title={widget.title}>{widget.title || def.label}</h3>
        <span className="widget__spacer" />
        <LatencyBadge ms={ms} source={meta?.source} rows={meta?.rows} stale={refreshing} />
        {actions}
        {menu && menu.length > 0 && (
          <Menu
            items={menu}
            trigger={({ toggle, open }) => (
              <button
                type="button"
                className={`iconbtn widget__menu${open ? ' is-open' : ''}`}
                onClick={toggle}
                onPointerDown={(e) => e.stopPropagation()}
                aria-label={`Menu for ${widget.title}`}
                aria-haspopup="menu"
              >
                <Icon name="more" size={15} />
              </button>
            )}
          />
        )}
      </header>
      <div className={`widget__body${refreshing && result ? ' is-refreshing' : ''}`}>
        <WidgetBody widget={widget} vars={vars} result={result} spark={spark} batchError={batchError} onLatency={onLatency} compact={widget.layout.h <= 2 || widget.layout.w <= 2} />
      </div>
    </section>
  );
}
