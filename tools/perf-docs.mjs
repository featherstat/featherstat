#!/usr/bin/env node
// Turn the output of `featherstat bench --out <file>` into docs/performance.json,
// and refresh the tables in docs/PERFORMANCE.md and README.md from that JSON.
//
//   node tools/perf-docs.mjs                                   refresh the tables only
//   node tools/perf-docs.mjs --bench data/bench.json           also replace the main run
//   node tools/perf-docs.mjs --traffic without=a.json,b.json --traffic with=c.json,d.json
//
// The text around the numbers (machine, database, notes) is edited by hand in the JSON.
import { readFileSync, writeFileSync, existsSync } from 'node:fs';
const root = new URL('../', import.meta.url);
const read = (p) => JSON.parse(readFileSync(p, 'utf8'));
const jsonPath = new URL('docs/performance.json', root);
const data = existsSync(jsonPath) ? read(jsonPath) : {};
const args = process.argv.slice(2);

const r2 = (n) => Math.round(n * 100) / 100;
const r1 = (n) => Math.round(n * 10) / 10;
function stat(rows, key = 'server_ms') {
  const v = rows.map((r) => r[key]).sort((a, b) => a - b);
  // nearest rank on n-1, the same as src/bench.rs prints
  const q = (p) => r2(v[Math.round((v.length - 1) * p)]);
  return { n: v.length, under10: r1((100 * v.filter((x) => x < 10).length) / v.length), p50: q(0.5), p95: q(0.95), p99: q(0.99), max: r2(v.at(-1)) };
}
const isCold = (r) => r.pass.endsWith('cold');
const GROUPS = [
  ['dashboard', 'Dashboard questions', (r) => r.class === 'dashboard'],
  ['adhoc', 'Ad-hoc questions (no prepared table)', (r) => r.class === 'adhoc'],
  ['board', 'Built-in dashboards, all widgets at once', (r) => r.class === 'board'],
  ['all', 'Everything', () => true],
];
const BINS = [0.1, 0.2, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500];

for (let i = 0; i < args.length; i++) {
  if (args[i] === '--bench') {
    const rows = read(args[++i]).filter((r) => !r.error);
    data.groups = GROUPS.map(([id, label, f]) => {
      const g = rows.filter(f);
      return { id, label, all: stat(g), cold: stat(g.filter(isCold)), live: stat(g.filter((r) => !isCold(r))), roundTrip: stat(g, 'trip_ms') };
    });
    data.ranges = ['15m', '1h', '4h', '24h', '2d', '7d', '30d'].map((range) => {
      const g = rows.filter((r) => r.range === range);
      return { range, cold: stat(g.filter(isCold)), live: stat(g.filter((r) => !isCold(r))) };
    });
    data.histogram = BINS.map((to, k) => {
      const inBin = rows.filter((r) => r.server_ms < to && r.server_ms >= (BINS[k - 1] ?? 0));
      return { from: BINS[k - 1] ?? 0, to, cold: inBin.filter(isCold).length, live: inBin.filter((r) => !isCold(r)).length };
    });
    data.slowest = [...rows].sort((a, b) => b.server_ms - a.server_ms).slice(0, 12)
      .map((r) => ({ ms: r2(r.server_ms), question: r.name, range: r.range, first: isCold(r), from: r.source }));
    data.over10 = rows.filter((r) => r.server_ms >= 10).length;
    data.errors = read(args[i]).length - rows.length;
  } else if (args[i] === '--traffic') {
    const [label, files] = args[++i].split('=');
    data.traffic ??= {};
    data.traffic[label] = files.split(',').map((f) => {
      const d = read(f).filter((r) => r.class === 'dashboard');
      return { all: stat(d), cold: stat(d.filter(isCold)), live: stat(d.filter((r) => !isCold(r))) };
    });
  }
}
writeFileSync(jsonPath, JSON.stringify(data, null, 2) + '\n');

const f2 = (n) => n.toFixed(2);
const row = (label, s) => `| ${label} | ${s.n.toLocaleString('en-US')} | ${s.under10.toFixed(1)}% | ${f2(s.p50)} | ${f2(s.p95)} | ${f2(s.p99)} | ${f2(s.max)} |`;
const head = '| | answers | under 10 ms | p50 | p95 | p99 | slowest |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: |';
const g = (id) => data.groups.find((x) => x.id === id);
const range3 = (runs, part, key) => { const v = runs.map((x) => x[part][key]); const d = key === 'under10' ? 1 : 2; return Math.min(...v).toFixed(d) + ' to ' + Math.max(...v).toFixed(d); };
const T = {
  summary: [head, row('**Dashboard questions**', g('dashboard').all), row('first time asked', g('dashboard').cold), row('live refresh', g('dashboard').live),
    row('**Ad-hoc questions**', g('adhoc').all), row('first time asked', g('adhoc').cold), row('live refresh', g('adhoc').live),
    row('**Built-in dashboards, all widgets at once**', g('board').all), row('first time asked', g('board').cold), row('live refresh', g('board').live),
    row('**Everything**', g('all').all), row('first time asked', g('all').cold), row('live refresh', g('all').live)].join('\n'),
  ranges: ['| time range | first time: under 10 ms | first time: p95 | live refresh: under 10 ms | live refresh: p95 |', '| --- | ---: | ---: | ---: | ---: |',
    ...data.ranges.map((r) => `| ${r.range} | ${r.cold.under10.toFixed(1)}% | ${f2(r.cold.p95)} ms | ${r.live.under10.toFixed(1)}% | ${f2(r.live.p95)} ms |`)].join('\n'),
  slowest: ['| ms | question | time range | asked |', '| ---: | --- | --- | --- |', ...data.slowest.map((s) => `| ${f2(s.ms)} | ${s.question} | ${s.range} | ${s.first ? 'first time' : 'live refresh'} |`)].join('\n'),
  roundtrip: ['| | round trip under 10 ms | round trip p95 |', '| --- | ---: | ---: |', ...data.groups.map((x) => `| ${x.label} | ${x.roundTrip.under10.toFixed(1)}% | ${f2(x.roundTrip.p95)} ms |`)].join('\n'),
  traffic: ['| dashboard questions, 3 runs each | no data arriving | about 12 events a second | 200 events a second |', '| --- | ---: | ---: | ---: |',
    ...[['all: under 10 ms', 'all', 'under10', '%'], ['all: p95', 'all', 'p95', ' ms'], ['first time: under 10 ms', 'cold', 'under10', '%'], ['live refresh: under 10 ms', 'live', 'under10', '%'], ['live refresh: p50', 'live', 'p50', ' ms'], ['live refresh: p95', 'live', 'p95', ' ms']]
      .map(([l, part, key, u]) => `| ${l} | ${range3(data.traffic.without, part, key)}${u} | ${range3(data.traffic.with, part, key)}${u} | ${range3(data.traffic.heavy, part, key)}${u} |`)].join('\n'),
  readme: ['| what was measured | result |', '| --- | --- |',
    `| Dashboard questions answered in under 10 ms, while about 12 events a second arrive (a million a day), 3 runs | **${range3(data.traffic.with, 'all', 'under10')}%** |`,
    `| The same at 200 events a second, 3 runs | ${range3(data.traffic.heavy, 'all', 'under10')}% |`,
    `| The same with no data arriving, the full run | ${g('dashboard').all.under10.toFixed(1)}% |`,
    `| Half of all ${g('all').all.n.toLocaleString('en-US')} answers came back within | ${f2(g('all').all.p50)} ms |`,
    `| Slowest answer (a 30 day scan of raw rows) | ${Math.round(g('all').all.max)} ms |`,
    `| Acknowledged events lost after ${data.durability.kills} times \`kill -9\` under load | ${data.durability.lost} of ${data.durability.acknowledged.toLocaleString('en-US')} |`].join('\n'),
};
for (const file of ['README.md', 'docs/PERFORMANCE.md']) {
  const url = new URL(file, root);
  if (!existsSync(url)) continue;
  const s = readFileSync(url, 'utf8').replace(/(<!-- perf:(\w+) -->\n)[\s\S]*?(<!-- \/perf -->)/g, (_, a, name, b) => {
    if (!T[name]) throw new Error(`${file}: no table called ${name}`);
    return `${a}${T[name]}\n${b}`;
  });
  writeFileSync(url, s);
}
