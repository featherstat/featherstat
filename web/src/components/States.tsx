// Empty / loading / error states, used inside widgets and as whole-page states.
import type { ReactNode } from 'react';
import { Icon } from './Icon';

export function Loading({ label = 'Loading' }: { label?: string }) {
  return (
    <div className="state state--loading" role="status" aria-live="polite">
      <span className="state__bars" aria-hidden="true"><i /><i /><i /><i /></span>
      <span className="state__text">{label}</span>
    </div>
  );
}

export function Empty({ title = 'No data', hint, action }: { title?: string; hint?: ReactNode; action?: ReactNode }) {
  return (
    <div className="state state--empty">
      <span className="state__title">{title}</span>
      {hint && <span className="state__text">{hint}</span>}
      {action}
    </div>
  );
}

export function ErrorState({ message, onRetry, compact }: { message: string; onRetry?: () => void; compact?: boolean }) {
  return (
    <div className={`state state--error${compact ? ' state--compact' : ''}`} role="alert">
      <span className="state__title"><Icon name="alert" size={14} /> {compact ? message : 'Could not load'}</span>
      {!compact && <span className="state__text state__text--mono">{message}</span>}
      {onRetry && (
        <button type="button" className="btn btn--sm" onClick={onRetry}>
          <Icon name="refresh" size={13} /> Retry
        </button>
      )}
    </div>
  );
}

/** A thin strip for a failure that should not hide the stale data underneath it. */
export function ErrorStrip({ message, onRetry }: { message: string; onRetry?: () => void }) {
  return (
    <div className="strip strip--error" role="alert">
      <Icon name="alert" size={14} />
      <span className="strip__text">{message}</span>
      {onRetry && <button type="button" className="btn btn--sm btn--ghost" onClick={onRetry}>Retry</button>}
    </div>
  );
}

/** Routes that are filled in by a later pass. */
export function ComingSoon({ title, blurb, endpoints }: { title: string; blurb: string; endpoints?: string[] }) {
  return (
    <div className="page">
      <header className="page__head">
        <div>
          <h1 className="page__title">{title}</h1>
          <p className="page__sub">{blurb}</p>
        </div>
      </header>
      <div className="soon">
        <span className="soon__tag">Coming in the next pass</span>
        <p>This route is wired into the shell and the global time controls. The page itself is not built yet.</p>
        {endpoints && endpoints.length > 0 && (
          <ul className="soon__list">
            {endpoints.map((e) => <li key={e}><code>{e}</code></li>)}
          </ul>
        )}
      </div>
    </div>
  );
}
