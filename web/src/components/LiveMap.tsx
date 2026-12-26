// Public entry for the live points map: loads the geometry on first use (like charts/WorldMap).
import { lazy, Suspense } from 'react';
import type { LiveMapProps } from './LiveMapImpl';
import { Loading } from './States';

export type { LiveMapPoint, LiveMapProps } from './LiveMapImpl';

const Impl = lazy(() => import('./LiveMapImpl'));

export function LiveMap(props: LiveMapProps) {
  return (
    <Suspense fallback={<Loading label="Loading map" />}>
      <Impl {...props} />
    </Suspense>
  );
}
