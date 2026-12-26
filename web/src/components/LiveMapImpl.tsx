// World map with pulsing dots at lat/lng. Same projection and geometry as the choropleth
// in charts/WorldMapImpl (Natural Earth 110m, no Antarctica) — that module keeps its
// projection private, so it is rebuilt here. Imported lazily through ./LiveMap.
import { geoNaturalEarth1, geoPath, type GeoProjection } from 'd3-geo';
import type { Feature, FeatureCollection, Geometry } from 'geojson';
import { feature } from 'topojson-client';
import type { GeometryCollection, Topology } from 'topojson-specification';
import world from 'world-atlas/countries-110m.json';
import { tipHide, tipShow } from '../lib/tip';
import { countryName } from './RowsBits';
import './LiveMap.css';

export interface LiveMapPoint {
  lat: number;
  lng: number;
  city: string;
  country: string;
  n: number;
}

export interface LiveMapProps {
  points: LiveMapPoint[];
  /** What `n` counts, for the tooltip. */
  label?: string;
}

const W = 960;
const H = 470;

let geo: { land: string; projection: GeoProjection } | null = null;

function getGeo() {
  if (geo) return geo;
  const topo = world as unknown as Topology<{ countries: GeometryCollection<{ name: string }> }>;
  const fc = feature(topo, topo.objects.countries) as FeatureCollection<Geometry, { name: string }>;
  const land: Feature<Geometry, { name: string }>[] = fc.features.filter((f) => String(f.id) !== '010');
  const projection = geoNaturalEarth1().fitExtent([[4, 4], [W - 4, H - 4]], { type: 'FeatureCollection', features: land });
  const path = geoPath(projection);
  geo = { land: land.map((f) => path(f) ?? '').join(''), projection };
  return geo;
}

export default function LiveMapImpl({ points, label = 'visitors' }: LiveMapProps) {
  const { land, projection } = getGeo();
  const max = Math.max(1, ...points.map((p) => p.n));
  const total = points.reduce((s, p) => s + p.n, 0);
  // Big dots first, so a small one on top of a big one stays hoverable.
  const placed = [...points]
    .sort((a, b) => b.n - a.n)
    .map((p) => {
      const xy = Number.isFinite(p.lat) && Number.isFinite(p.lng) ? projection([p.lng, p.lat]) : null;
      return xy ? { p, x: xy[0], y: xy[1], r: 3 + Math.sqrt(p.n / max) * 11 } : null;
    })
    .filter((v): v is NonNullable<typeof v> => v !== null);

  return (
    <div className="livemap">
      <svg className="livemap__svg" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="xMidYMid meet" role="img" aria-label={`${label} by place, right now`}>
        <path className="livemap__land" d={land} />
        {placed.map(({ p, x, y, r }, i) => (
          <g
            key={`${p.lat},${p.lng}`}
            className="livemap__pt"
            style={{ transform: `translate(${x.toFixed(1)}px, ${y.toFixed(1)}px)` }}
            onPointerMove={(e) =>
              tipShow(e.clientX, e.clientY, [p.city, countryName(p.country)].filter(Boolean).join(', ') || 'Unknown place', [
                { color: 'var(--series-1)', value: p.n.toLocaleString('en-US'), name: label },
              ])
            }
            onPointerLeave={tipHide}
          >
            <circle className="livemap__pulse" r={r} style={{ animationDelay: `${-((i * 0.37) % 2.4).toFixed(2)}s` }} />
            <circle className="livemap__dot" r={r} />
            <circle className="livemap__core" r={Math.min(2, r / 2)} />
          </g>
        ))}
      </svg>
      <div className="livemap__legend">
        {placed.length > 0
          ? `${placed.length.toLocaleString('en-US')} ${placed.length === 1 ? 'place' : 'places'} · ${total.toLocaleString('en-US')} ${label} · dot area ∝ ${label}`
          : 'Nobody on the map right now'}
      </div>
    </div>
  );
}
