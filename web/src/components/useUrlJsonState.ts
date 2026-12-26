// Page state mirrored into one URL parameter as JSON, the way Explore keeps `?q=`:
// read once on mount, written back (debounced, replace) so the address bar is shareable.
import { useEffect, useMemo, useState } from 'react';
import { useSearchParams } from 'react-router-dom';
import { useDebounced } from '../lib/hooks';

export function useUrlJsonState<T>(
  param: string,
  parse: (raw: unknown) => T | null,
  initial: () => T,
  debounceMs = 300,
): [T, (next: T | ((prev: T) => T)) => void, T] {
  const [params, setParams] = useSearchParams();
  const fromUrl = useMemo(() => {
    const raw = params.get(param);
    if (!raw) return null;
    try {
      return parse(JSON.parse(raw));
    } catch {
      return null;
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  const [state, setState] = useState<T>(() => fromUrl ?? initial());
  const settled = useDebounced(state, debounceMs);

  useEffect(() => {
    const text = JSON.stringify(settled);
    if (params.get(param) === text) return;
    setParams(
      (p) => {
        const next = new URLSearchParams(p);
        next.set(param, text);
        return next;
      },
      { replace: true },
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [settled]);

  return [state, setState, settled];
}
