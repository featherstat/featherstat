// Charts, drawn as plain SVG and HTML from docs/performance.json.
const fmt = (n) => n.toLocaleString('en-US');

/** How long the answers took: one bar per step, first time asked + live refresh. */
export function distribution(perf) {
  const bins = perf.histogram;
  const all = perf.groups.find((g) => g.id === 'all').all;
  const W = 1000, base = 150, top = 26, step = W / bins.length;
  const max = Math.max(...bins.map((b) => b.cold + b.live));
  const h = (n) => Math.max((n / max) * (base - top), 1.5);
  const tenth = bins.findIndex((b) => b.from === 10) * step;
  const bars = bins.map((b, i) => {
    const x = (i * step + 2).toFixed(1), w = (step - 4).toFixed(1);
    const hc = b.cold ? h(b.cold) : 0, hl = b.live ? h(b.live) : 0, gap = hc && hl ? 2 : 0;
    return `<g class="bin" data-tip="${fmt(b.from)} to ${fmt(b.to)} ms: ${b.live} live refresh, ${b.cold} first time asked"><rect class="hit" x="${(i * step).toFixed(1)}" y="0" width="${step.toFixed(1)}" height="${base}"/>${hc ? `<rect class="s-cold" x="${x}" y="${(base - hc).toFixed(1)}" width="${w}" height="${hc.toFixed(1)}"/>` : ''}${hl ? `<rect class="s-live" x="${x}" y="${(base - hc - gap - hl).toFixed(1)}" width="${w}" height="${hl.toFixed(1)}"/>` : ''}</g>`;
  }).join('');
  // HTML labels, so they keep their size when the drawing is scaled
  const edges = bins.map((b) => `<span${[0.1, 1, 10, 100].includes(b.to) ? ' class="major"' : ''}>${fmt(b.to)}</span>`).join('');
  return `<figure class="dist">
<figcaption><span class="t">How long ${fmt(all.n)} answers took</span><span class="key"><i class="k-live"></i>live refresh</span><span class="key"><i class="k-cold"></i>first time asked</span></figcaption>
<div class="plot"><div class="marks"><span>${all.under10}% under 10 ms</span><span>slowest ${Math.round(all.max)} ms</span></div>
<svg viewBox="0 0 ${W} ${base}" preserveAspectRatio="none" role="img" aria-label="${all.under10} percent of ${fmt(all.n)} answers took less than 10 milliseconds. The slowest took ${Math.round(all.max)}.">
<rect class="slowzone" x="${tenth.toFixed(1)}" y="0" width="${(W - tenth).toFixed(1)}" height="${base}"/>${bars}<line class="ten" x1="${tenth.toFixed(1)}" x2="${tenth.toFixed(1)}" y1="0" y2="${base}"/></svg>
<div class="edges" aria-hidden="true">${edges}</div></div>
<p class="cond">Milliseconds in the server, ${perf.date}. ${perf.machine.name}, ${perf.machine.cores} cores, load average ${perf.machine.load}. ${(perf.database.events / 1e6).toFixed(1)} million events. ${perf.conditions}</p>
<details><summary>Show as a table</summary><div class="scroll" tabindex="0"><table><thead><tr><th>ms</th><th class="num">live refresh</th><th class="num">first time asked</th></tr></thead><tbody>${bins.map((b) => `<tr><td>${fmt(b.from)} to ${fmt(b.to)}</td><td class="num">${b.live}</td><td class="num">${b.cold}</td></tr>`).join('')}</tbody></table></div></details>
</figure>`;
}

/** The figures for the landing page, the unflattering ones too. */
export function readouts(perf) {
  const all = perf.groups.find((g) => g.id === 'all').all;
  const range = (runs) => { const v = runs.map((r) => r.all.under10); return `${Math.min(...v)}–${Math.max(...v)}`; };
  const cell = (value, unit, label) => `<div><dt>${label}</dt><dd>${value}<small>${unit}</small></dd></div>`;
  return `<dl class="readouts">
${cell(range(perf.traffic.with), '%', 'dashboard questions under 10 ms, while a million events a day arrive')}
${cell(range(perf.traffic.heavy), '%', 'the same at 200 events a second')}
${cell(all.p50.toFixed(2), 'ms', `median of ${fmt(all.n)} answers, no data arriving`)}
${cell(String(Math.round(all.max)), 'ms', 'slowest of them')}
${cell(String(perf.durability.lost), 'lost', `of ${fmt(perf.durability.acknowledged)} acknowledged events, after ${perf.durability.kills} times kill -9`)}
</dl>`;
}
