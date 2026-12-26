// Public entry for the world map: loads the geometry on first use.
import { lazy, Suspense } from 'react';
import { Loading } from '../States';
import type { WorldMapProps } from './WorldMapImpl';

export type { WorldMapDatum, WorldMapProps } from './WorldMapImpl';

const Impl = lazy(() => import('./WorldMapImpl'));

export function WorldMap(props: WorldMapProps) {
  return (
    <Suspense fallback={<Loading label="Loading map" />}>
      <Impl {...props} />
    </Suspense>
  );
}
