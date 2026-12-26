// "How is this calculated?" — the dataset, aggregation and filter behind a chart, and whether
// the server answered it from summaries or by reading rows (the response's meta.source).
import { useRef, useState } from 'react';
import type { Query, QueryMeta } from '../../api/types';
import { formatLatency } from '../../lib/format';
import { explain, fieldLabel, queryDatasets, sourceWords, type Vocabulary } from '../../lib/measures';
import { Icon } from '../Icon';
import { Pop } from './parts';
import './sentence.css';

export function HowCalculated({ vocab, query, meta }: { vocab: Vocabulary; query: Query; meta?: QueryMeta }) {
  const [open, setOpen] = useState(false);
  const anchor = useRef<HTMLSpanElement>(null);
  return (
    <span ref={anchor} className="popover-anchor">
      <button type="button" className="btn btn--sm btn--ghost howcalc__btn" onClick={() => setOpen((o) => !o)} aria-haspopup="dialog" aria-expanded={open}>
        <Icon name="help" size={13} /> How is this calculated?
      </button>
      {open && <Pop anchor={anchor} onClose={() => setOpen(false)} className="howcalc" label="How this is calculated">{body()}</Pop>}
    </span>
  );

  function body() {

        const e = explain(vocab, query);
        const datasets = queryDatasets(query);
        return (
          <div data-testid="howcalc">
            <h3>How this is calculated</h3>
            <ol>
              {e.series.map((s) => (
                <li key={s.key}>
                  <span className="howcalc__key">{s.key}</span>
                  <span>
                    {s.text}
                    {s.filter ? <> where <code>{s.filter}</code></> : <span className="howcalc__dim"> (every row)</span>}
                  </span>
                </li>
              ))}
              {e.formulas.map((f, i) => (
                <li key={`f${i}`}>
                  <span className="howcalc__key">=</span>
                  <span>Shown: <code>{f}</code></span>
                </li>
              ))}
            </ol>
            {e.filter && <p>Only rows matching <code>{e.filter}</code> are counted.</p>}
            {e.groupBy.length > 0 && <p>One result per {e.groupBy.map((g) => fieldLabel(vocab, datasets, g)).join(' and ')}.</p>}
            {query.compare === 'previous' && <p>The same is calculated for the period of equal length just before.</p>}
            <p className="howcalc__source">
              {meta ? (
                <>
                  {sourceWords(meta.source)} It took the server {formatLatency(meta.ms)}
                  {meta.rows !== undefined ? ` and read ${meta.rows.toLocaleString('en-US')} ${meta.rows === 1 ? 'row' : 'rows'} from the database` : ''}.{' '}
                  <span className="howcalc__dim">Source: <code>{meta.source}</code></span>
                </>
              ) : (
                'Waiting for the answer.'
              )}
            </p>
          </div>
        );
  }
}
