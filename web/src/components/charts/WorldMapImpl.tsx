// World choropleth (Natural Earth 110m). Imported lazily through ./WorldMap so the
// geometry stays out of the main bundle.
import { geoNaturalEarth1, geoPath } from 'd3-geo';
import type { Feature, FeatureCollection, Geometry } from 'geojson';
import { useMemo } from 'react';
import { feature } from 'topojson-client';
import type { GeometryCollection, Topology } from 'topojson-specification';
import world from 'world-atlas/countries-110m.json';
import type { Unit } from '../../api/types';
import { formatValue } from '../../lib/format';
import { sequentialSteps } from '../../lib/palette';
import { tipHide, tipShow } from '../../lib/tip';
import { useUi } from '../../store/ui';

export interface WorldMapDatum {
  /** ISO 3166-1 alpha-2, as stored in the `country` field. */
  code: string;
  value: number;
}

export interface WorldMapProps {
  data: WorldMapDatum[];
  unit?: Unit;
  decimals?: number | null;
  /** What the value is, for the tooltip ("Visitors"). */
  label?: string;
  onSelect?: (code: string) => void;
}

// ISO alpha-2 → ISO numeric (the id world-atlas uses), packed as AA000 pairs.
const ISO =
  'AF004AL008DZ012AO024AQ010AR032AM051AU036AT040AZ031BS044BD050BY112BE056BZ084BJ204BT064BO068BA070BW072' +
  'BR076BN096BG100BF854BI108KH116CM120CA124CF140TD148CL152CN156CO170CG178CD180CR188CI384HR191CU192CY196' +
  'CZ203DK208DJ262DO214EC218EG818SV222GQ226ER232EE233SZ748ET231FK238FJ242FI246FR250TF260GA266GM270GE268' +
  'DE276GH288GR300GL304GT320GN324GW624GY328HT332HN340HU348IS352IN356ID360IR364IQ368IE372IL376IT380JM388' +
  'JP392JO400KZ398KE404KP408KR410KW414KG417LA418LV428LB422LS426LR430LY434LT440LU442MG450MW454MY458ML466' +
  'MR478MX484MD498MN496ME499MA504MZ508MM104NA516NP524NL528NC540NZ554NI558NE562NG566MK807NO578OM512PK586' +
  'PA591PG598PY600PE604PH608PL616PT620PR630QA634RO642RU643RW646SA682SN686RS688SL694SK703SI705SB090SO706' +
  'ZA710SS728ES724LK144SD729SR740SE752CH756SY760TW158TJ762TZ834TH764TL626TG768TT780TN788TR792TM795UG800' +
  'UA804AE784GB826US840UY858UZ860VU548VE862VN704EH732YE887ZM894ZW716PS275SG702HK344BH048MT470MU480MV462' +
  'CV132KM174LI438AD020MC492SM674BB052LC662GD308AG028DM212KN659VC670SC690ST678WS882TO776BM060FO234GF254';

const NUM_TO_ISO = new Map<string, string>();
for (let i = 0; i < ISO.length; i += 5) NUM_TO_ISO.set(ISO.slice(i + 2, i + 5), ISO.slice(i, i + 2));

const W = 960;
const H = 470;

interface Shape {
  code: string | null;
  name: string;
  d: string;
}

let shapes: Shape[] | null = null;

function getShapes(): Shape[] {
  if (shapes) return shapes;
  const topo = world as unknown as Topology<{ countries: GeometryCollection<{ name: string }> }>;
  const fc = feature(topo, topo.objects.countries) as FeatureCollection<Geometry, { name: string }>;
  const land: Feature<Geometry, { name: string }>[] = fc.features.filter((f) => String(f.id) !== '010'); // no Antarctica
  const projection = geoNaturalEarth1().fitExtent([[4, 4], [W - 4, H - 4]], { type: 'FeatureCollection', features: land });
  const path = geoPath(projection);
  shapes = land.map((f) => ({
    code: f.id !== undefined ? (NUM_TO_ISO.get(String(f.id).padStart(3, '0')) ?? null) : null,
    name: f.properties?.name ?? '',
    d: path(f) ?? '',
  }));
  return shapes;
}

const STEPS = 6;

export default function WorldMapImpl({ data, unit = '', decimals, label = 'Value', onSelect }: WorldMapProps) {
  const theme = useUi((s) => s.theme);
  const all = getShapes();
  const ramp = useMemo(() => sequentialSteps(theme, STEPS), [theme]);
  const values = useMemo(() => {
    const m = new Map<string, number>();
    for (const d of data) if (d.code) m.set(d.code.toUpperCase(), (m.get(d.code.toUpperCase()) ?? 0) + d.value);
    return m;
  }, [data]);
  const max = Math.max(0, ...values.values());
  const onMap = new Set(all.map((s) => s.code).filter(Boolean));
  const offMap = [...values.keys()].filter((c) => !onMap.has(c)).length;

  // Country totals are heavily skewed, so the classes are spaced on a square-root scale.
  const step = (v: number) => Math.min(STEPS - 1, Math.floor(Math.sqrt(v / max) * STEPS));
  const bound = (i: number) => (i / STEPS) ** 2 * max;

  return (
    <div className="worldmap">
      <svg className="worldmap__svg" viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="xMidYMid meet" role="img" aria-label={`${label} by country`}>
        {all.map((s, i) => {
          const v = s.code ? values.get(s.code) : undefined;
          const has = v !== undefined && v > 0 && max > 0;
          const show = (e: React.PointerEvent) =>
            tipShow(e.clientX, e.clientY, s.name || s.code || 'Unknown', [
              has ? { color: ramp[step(v)], value: formatValue(v, unit, decimals), name: label } : { value: '–', name: 'no data' },
            ]);
          return (
            <path
              key={i}
              className={`worldmap__country${has ? ' has-data' : ''}${onSelect && s.code ? ' is-click' : ''}`}
              d={s.d}
              style={has ? { fill: ramp[step(v)] } : undefined}
              onPointerMove={show}
              onPointerLeave={tipHide}
              onClick={onSelect && s.code ? () => onSelect(s.code!) : undefined}
            />
          );
        })}
      </svg>
      <div className="worldmap__legend">
        {max > 0 ? (
          <>
            <span className="worldmap__tick">0</span>
            <span className="worldmap__ramp" title="Square-root scale">
              {ramp.map((c, i) => (
                <i key={c + i} style={{ background: c }} title={`${formatValue(bound(i), unit, decimals)} – ${formatValue(bound(i + 1), unit, decimals)}`} />
              ))}
            </span>
            <span className="worldmap__tick">{formatValue(max, unit, decimals)}</span>
            <span className="worldmap__note">{label} · √ scale{offMap > 0 ? ` · ${offMap} too small to draw` : ''}</span>
          </>
        ) : (
          <span className="worldmap__note">No data in this window</span>
        )}
      </div>
    </div>
  );
}
