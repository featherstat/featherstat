// Builds the website from the Markdown and JSON in this repository.
//
//   README.md               the landing page (each "## " section becomes one band)
//   docs/, tracker/README.md, CHANGELOG.md   the other pages
//   docs/README.md          the order of the side menu
//   docs/performance.json   the charts
//
// There is no text about the product in this folder. A link to a file, a page
// or a heading that does not exist stops the build.
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, rmSync, statSync, writeFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
import { dirname, join, posix } from 'node:path';
import { fileURLToPath } from 'node:url';
import MarkdownIt from 'markdown-it';
import { execFileSync } from 'node:child_process';
import hljs from 'highlight.js/lib/common';
import { distribution, readouts } from './charts.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = process.env.SITE_ROOT ?? join(here, '..');
const out = process.env.SITE_OUT ?? join(here, 'dist');
const ORIGIN = 'https://featherstat.com';
const REPO = 'https://github.com/featherstat/featherstat';
const BRANCH = 'main';


const errors = [];
const fail = (file, message) => errors.push(`${file}: ${message}`);
const read = (p) => readFileSync(join(root, p), 'utf8');
const esc = (s) => String(s).replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

// ---- which file is which page ---------------------------------------------
// Only what is in git: a private note that happens to lie in docs/ must never be published.
const tracked = new Set(execFileSync('git', ['-C', join(import.meta.dirname, '..'), 'ls-files', '-z', '--cached', 'docs'], { encoding: 'utf8' }).split('\0'));
const list = (dir) => readdirSync(join(root, dir)).filter((f) => f.endsWith('.md') && tracked.has(`${dir}/${f}`));
const pages = new Map([['README.md', '/']]);
const special = { 'README.md': '/docs/', 'PERFORMANCE.md': '/performance/', 'COMPARISON.md': '/compare/' };
for (const f of list('docs'))
  pages.set(`docs/${f}`, special[f] ?? `/docs/${f.slice(0, -3).toLowerCase()}/`);
for (const f of list('docs/tutorials'))
  pages.set(`docs/tutorials/${f}`, f === 'README.md' ? '/tutorials/' : `/tutorials/${f.replace(/^\d+-|\.md$/g, '')}/`);
pages.set('tracker/README.md', '/docs/tracker/');
pages.set('CHANGELOG.md', '/docs/changelog/');

// ---- Markdown --------------------------------------------------------------
// the same heading ids as GitHub makes, so one #link works in both places
const slug = (s) => s.trim().toLowerCase().replace(/[^\p{L}\p{N}\p{M}\p{Pc}\- ]/gu, '').replace(/ /g, '-');
const plain = (t) => (t.children ?? []).map((c) => (c.type === 'text' || c.type === 'code_inline' ? c.content : c.type === 'softbreak' ? ' ' : '')).join('');

const md = new MarkdownIt({
  html: true,
  highlight: (code, lang) => (lang && hljs.getLanguage(lang) ? hljs.highlight(code, { language: lang }).value : esc(code)),
});
md.core.ruler.push('ids', (state) => {
  const seen = new Map();
  const list = [];
  state.tokens.forEach((t, i) => {
    if (t.type !== 'heading_open') return;
    const text = plain(state.tokens[i + 1]);
    const base = slug(text);
    const n = seen.get(base) ?? 0;
    seen.set(base, n + 1);
    const id = n ? `${base}-${n}` : base;
    t.attrSet('id', id);
    list.push({ id, text, level: Number(t.tag[1]) });
  });
  state.env.headings = list;
});
const fence = md.renderer.rules.fence;
md.renderer.rules.fence = (...a) => `<div class="code">${fence(...a).trimEnd().replace('<pre>', '<pre tabindex="0">')}</div>\n`;
md.renderer.rules.table_open = () => '<div class="scroll" tabindex="0"><table>\n';
md.renderer.rules.table_close = () => '</table></div>\n';
// columns are aligned with a class, because the pages allow no inline styles
for (const cell of ['th_open', 'td_open'])
  md.renderer.rules[cell] = (tokens, i, options, env, self) => {
    if (/right/.test(tokens[i].attrGet('style') ?? '')) tokens[i].attrs = [['class', 'num']];
    return self.renderToken(tokens, i, options);
  };
md.renderer.rules.heading_close = (tokens, i) => {
  const open = tokens[i - 2];
  return open.tag === 'h1' ? '</h1>\n' : `<a class="anchor" href="#${open.attrGet('id')}" aria-label="Link to this section">#</a></${open.tag}>\n`;
};
const parse = (text) => { const env = {}; const tokens = md.parse(text, env); return { env, html: () => md.renderer.render(tokens, md.options, env) }; };

const headingIds = new Map();
for (const file of pages.keys()) headingIds.set(file, new Set(parse(read(file)).env.headings.map((h) => h.id)));

// ---- links and images ------------------------------------------------------
const images = new Map();
function webpSize(file) {
  const b = readFileSync(join(root, file));
  const kind = b.toString('latin1', 12, 16);
  if (kind === 'VP8X') return [1 + b.readUIntLE(24, 3), 1 + b.readUIntLE(27, 3)];
  if (kind === 'VP8 ') return [b.readUInt16LE(26) & 0x3fff, b.readUInt16LE(28) & 0x3fff];
  if (kind === 'VP8L') { const n = b.readUInt32LE(21); return [(n & 0x3fff) + 1, ((n >> 14) & 0x3fff) + 1]; }
  throw new Error(`${file}: not a WebP image`);
}
function image(from, src) {
  const file = posix.join(posix.dirname(from), src);
  if (!existsSync(join(root, file))) { fail(from, `image not found: ${src}`); return { url: '', size: [0, 0] }; }
  if (!images.has(file)) {
    const hash = createHash('sha256').update(readFileSync(join(root, file))).digest('hex').slice(0, 8);
    images.set(file, { url: `/img/${posix.basename(file).replace(/\.(\w+)$/, `.${hash}.$1`)}`, size: webpSize(file) });
  }
  return images.get(file);
}
/** null = show the text without a link */
function link(from, href) {
  if (/^(https?:|mailto:)/.test(href)) return href;
  const [path, anchor] = decodeURI(href).split('#');
  const file = path ? posix.join(posix.dirname(from), path) : from;
  if (file.startsWith('..') || !existsSync(join(root, file))) { fail(from, `link to a file that does not exist: ${href}`); return '#'; }
  if (pages.has(file)) {
    if (anchor && !headingIds.get(file).has(anchor)) fail(from, `link to a heading that does not exist: ${href}`);
    return (path ? pages.get(file) : '') + (anchor ? `#${anchor}` : '');
  }
  return `${REPO}/${statSync(join(root, file)).isDirectory() ? 'tree' : 'blob'}/${BRANCH}/${file}`;
}
function localise(from, html) {
  // <picture> with a light source and a dark image: two images, chosen by the theme
  html = html.replace(/(?:<p>)?<picture>([\s\S]*?)<\/picture>(?:<\/p>)?/g, (_, inner) => {
    const light = /srcset="([^"]+)"/.exec(inner)?.[1];
    const dark = /<img src="([^"]+)"/.exec(inner)?.[1];
    const alt = /alt="([^"]*)"/.exec(inner)?.[1];
    if (!light || !dark || !alt) { fail(from, 'a <picture> needs a light source, a dark image and an alt text'); return ''; }
    const one = (src, theme) => { const { url, size } = image(from, src); return `<a class="for-${theme}" href="${url}"><img src="${url}" alt="${alt}" width="${size[0]}" height="${size[1]}" loading="lazy" decoding="async"></a>`; };
    return `<figure class="shot">${one(dark, 'dark')}${one(light, 'light')}</figure>`;
  });
  html = html.replace(/<a href="([^"]+)">([\s\S]*?)<\/a>/g, (all, href, text) => {
    if (href.startsWith('/img/')) return all;
    const to = link(from, href.replace(/&amp;/g, '&'));
    return to === null ? text : `<a href="${esc(to)}">${text}</a>`;
  });
  // `docs/API.md` in running text is a link on the website
  return html.replace(/(<a [^>]*>)?<code>((?:docs|tracker)\/[\w/-]+\.md)<\/code>/g, (all, inLink, file) => (inLink || !pages.has(file) || file === from ? all : `<a href="${pages.get(file)}"><code>${file}</code></a>`));
}

// ---- the frame around every page -------------------------------------------
const perf = JSON.parse(read('docs/performance.json'));
const readme = read('README.md');
const NAME = /^# (.+)$/m.exec(readme)[1];
const MARK = '<svg class="mark" viewBox="0 0 24 24" aria-hidden="true"><path fill="currentColor" d="M4.5 19.5 17.2 3.2c2.9 4.6 1.3 10.3-4.3 12.3l-3.7 1.2 5.6-7.3-7.6 7.4z"/><path fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" d="m4.5 19.5-1.3 1.8"/></svg>';
const NAV = [['/tutorials/', 'Tutorials'], ['/docs/', 'Docs'], ['/performance/', 'Performance'], ['/compare/', 'Compare']];
const asset = {};
function frame({ url, title, description, body, file, cls = '' }) {
  const current = (href) => (url.startsWith(href) ? ' aria-current="page"' : '');
  const canonical = ORIGIN + url;
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${esc(title)}</title>
<meta name="description" content="${esc(description)}">
${file ? `<link rel="canonical" href="${canonical}">` : '<meta name="robots" content="noindex">'}
<meta property="og:type" content="website">
<meta property="og:site_name" content="${NAME}">
<meta property="og:title" content="${esc(title)}">
<meta property="og:description" content="${esc(description)}">
<meta property="og:url" content="${canonical}">
<meta property="og:image" content="${ORIGIN}/og.png">
<meta property="og:image:width" content="1200">
<meta property="og:image:height" content="630">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="/favicon.svg" type="image/svg+xml">
<link rel="preload" href="${asset.sans}" as="font" type="font/woff2" crossorigin>
<script src="${asset.theme}"></script>
<link rel="stylesheet" href="${asset.css}">
<script src="${asset.js}" defer></script>
</head>
<body class="${cls}">
<a class="skip" href="#main">Skip to the content</a>
<header class="top"><div class="wrap">
<a class="brand" href="/" aria-label="${NAME}">${MARK}<span>feather<b>stat</b></span></a>
<nav aria-label="Main">${NAV.map(([h, t]) => `<a href="${h}"${current(h)}>${t}</a>`).join('')}</nav>
<div class="tools"><a href="${REPO}">GitHub</a><button type="button" class="theme" aria-label="Switch between light and dark"><svg viewBox="0 0 16 16" aria-hidden="true"><circle cx="8" cy="8" r="5.5" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M8 2.5a5.5 5.5 0 0 1 0 11z" fill="currentColor"/></svg></button></div>
</div></header>
${body}
<footer><div class="wrap">
<span>${NAME} · Apache-2.0</span>
<nav aria-label="Footer"><a href="${pages.get('docs/PRIVACY.md')}">Privacy</a><a href="${pages.get('CHANGELOG.md')}">Changelog</a><a href="${REPO}">Source</a>${file ? `<a href="${REPO}/edit/${BRANCH}/${file}">Edit on GitHub</a>` : ''}</nav>
</div></footer>
</body>
</html>
`;
}
const written = new Map();
const write = (path, data) => { const p = join(out, path); mkdirSync(dirname(p), { recursive: true }); writeFileSync(p, data); if (path.endsWith('.html')) written.set(path, data); };

// ---- landing page ----------------------------------------------------------
const PICTURE = /<picture>[\s\S]*?<\/picture>/;
function landing() {
  const from = 'README.md';
  const [intro, ...rest] = readme.split(/^## /m);
  const sections = rest.map((s) => { const i = s.indexOf('\n'); return { title: s.slice(0, i).trim(), id: slug(s.slice(0, i)), text: s.slice(i + 1).trim() }; });
  const take = (title) => { const s = sections.find((x) => x.title === title); if (!s) fail(from, `the landing page needs a section "## ${title}"`); else s.shown = true; return s ?? { title, id: slug(title), text: '' }; };
  const headline = /^\*\*([\s\S]+?)\*\*$/m.exec(intro)?.[1].replace(/\s+/g, ' ') ?? '';
  if (!headline) fail(from, 'the landing page needs one bold paragraph under the title');
  const parts = intro.slice(intro.indexOf('**\n') + 3).split(PICTURE);
  const render = (t) => localise(from, parse(t).html());
  const band = (s, before = '', cls = '') => `<section class="band ${cls}"><div class="wrap"><h2 id="${s.id}">${esc(s.title)}</h2>${before}<div class="flow">${render(s.text)}</div></div></section>`;
  const cut = headline.lastIndexOf('. ') + 1;
  const features = take('What you get');
  // the readouts show the same figures as this table
  const speed = take('Performance');
  speed.text = speed.text.replace(/<!-- perf:readme -->[\s\S]*?<!-- \/perf -->/, '');
  const items = features.text.split(/^### /m).filter(Boolean).map((f) => { const i = f.indexOf('\n'); return { title: f.slice(0, i), text: f.slice(i + 1) }; });
  const body = `<main id="main">
<section class="hero"><div class="wrap">
<div class="lead"><h1>${esc(headline.slice(0, cut))} <em>${esc(headline.slice(cut + 1))}</em></h1>
<div class="intro">${render(parts[0])}<p class="go"><a class="btn primary" href="/tutorials/install/">Install</a><a class="btn" href="/performance/">All the numbers</a></p></div></div>
${distribution(perf)}
${localise(from, PICTURE.exec(intro)?.[0] ?? '')}
<div class="caption">${render(parts[1] ?? '')}</div>
</div></section>
${band(take('Quick start'), '', 'split')}
<section class="band"><div class="wrap"><h2 id="${features.id}">${esc(features.title)}</h2><div class="features">${items.map((f) => {
    const shot = PICTURE.exec(f.text)?.[0] ?? '';
    return `<article><div class="words"><h3>${esc(f.title)}</h3>${render(f.text.replace(shot, ''))}</div>${localise(from, shot)}</article>`;
  }).join('\n')}</div></div></section>
${band(speed, readouts(perf), 'speed')}
${band(take('Privacy'), '', 'split')}
${band(take('How it compares'), '', 'compare')}
${band(take('When to choose something else'), '', 'split')}
${band(take('Running more than one server'), '', 'split')}
${band(take('Documentation'), '', 'split index')}
</main>`;
  // sections only GitHub shows: not on the page, but their links are checked too
  for (const s of sections) if (!s.shown) render(s.text);
  write('index.html', frame({ url: '/', title: `${NAME}: ${headline.slice(0, cut).replace(/\.$/, '')}`, description: parts[0].trim().replace(/\s+/g, ' '), body, file: from, cls: 'landing' }));
}

// ---- all other pages -------------------------------------------------------
/** groups of links from an index page: [{title, links: [{file, text}]}] */
function menu(index) {
  const groups = [];
  for (const line of read(index).split('\n')) {
    const bold = /^\*\*(.+)\*\*$/.exec(line);
    if (bold) groups.push({ title: bold[1], links: [] });
    const item = /^(?:-|\d+\.) \[([^\]]+)\]\(([^)#]+)\)/.exec(line);
    if (!item) continue;
    if (!groups.length) groups.push({ title: '', links: [] });
    groups.at(-1).links.push({ text: item[1], file: posix.join(posix.dirname(index), item[2]) });
  }
  return groups;
}
const tutorialMenu = menu('docs/tutorials/README.md');
const docsMenu = menu('docs/README.md');
const listed = new Set([...docsMenu, ...tutorialMenu].flatMap((g) => g.links.map((l) => l.file)));
const extra = [...pages.keys()].filter((f) => !listed.has(f) && !['README.md', 'docs/README.md'].includes(f));
if (extra.length) docsMenu.push({ title: 'More', links: extra.map((file) => ({ file, text: /^# (.+)$/m.exec(read(file))[1] })) });

const text = (html) => html.replace(/<[^>]+>/g, '').replace(/\s+/g, ' ').replace(/&quot;/g, '"').replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&').trim();
function page(file) {
  const url = pages.get(file);
  const tutorial = file.startsWith('docs/tutorials/');
  const { env, html } = parse(read(file));
  const title = env.headings.find((h) => h.level === 1)?.text;
  if (!title) return fail(file, 'the page needs a "# title"');
  const content = localise(file, html()).replace(/<!-- chart:distribution -->/g, () => distribution(perf));
  const first = text(/<p>([\s\S]*?)<\/p>/.exec(content)?.[1] ?? title);
  const tag = tutorial ? 'ol' : 'ul';
  const side = (tutorial ? tutorialMenu : docsMenu).map((g) => `${g.title ? `<b>${esc(g.title)}</b>` : ''}<${tag}>${g.links.map((l) => `<li><a href="${pages.get(l.file)}"${l.file === file ? ' aria-current="page"' : ''}>${esc(l.text)}</a></li>`).join('')}</${tag}>`).join('');
  const toc = env.headings.filter((h) => h.level === 2);
  const body = `<div class="wrap doc">
<div class="side"><details><summary>${tutorial ? 'All tutorials' : 'All pages'}</summary>${side}</details><nav aria-label="Pages">${side}</nav></div>
<main id="main" class="prose">${content}</main>
${toc.length > 2 ? `<nav class="toc" aria-label="On this page"><b>On this page</b><ul>${toc.map((h) => `<li><a href="#${h.id}">${esc(h.text)}</a></li>`).join('')}</ul></nav>` : ''}
</div>`;
  write(`${url.slice(1)}index.html`, frame({ url, title: `${title} · ${NAME}`, description: first.length > 180 ? `${first.slice(0, 177).replace(/\s\S*$/, '')}…` : first, body, file }));
}

// ---- build -----------------------------------------------------------------
rmSync(out, { recursive: true, force: true });
mkdirSync(join(out, 'assets'), { recursive: true });
const hashed = (name, data) => {
  const p = `/assets/${name.replace(/\.(\w+)$/, `.${createHash('sha256').update(data).digest('hex').slice(0, 8)}.$1`)}`;
  writeFileSync(join(out, p), data);
  return p;
};
let faces = '';
for (const [pkg, family, weights] of [['ibm-plex-sans', 'IBM Plex Sans', [400, 500, 600]], ['ibm-plex-mono', 'IBM Plex Mono', [400, 500]]])
  for (const w of weights) {
    const p = hashed(`${pkg}-${w}.woff2`, readFileSync(join(here, `node_modules/@fontsource/${pkg}/files/${pkg}-latin-${w}-normal.woff2`)));
    if (pkg === 'ibm-plex-sans' && w === 400) asset.sans = p;
    faces += `@font-face{font-family:'${family}';font-style:normal;font-weight:${w};font-display:swap;src:url(${p}) format('woff2')}\n`;
  }
// the colours are the dashboard's own
asset.css = hashed('site.css', faces + read('web/src/styles/tokens.css') + readFileSync(join(here, 'assets/site.css'), 'utf8'));
asset.theme = hashed('theme.js', readFileSync(join(here, 'assets/theme.js')));
asset.js = hashed('site.js', readFileSync(join(here, 'assets/site.js')));
cpSync(join(here, 'static'), out, { recursive: true });

landing();
for (const file of pages.keys()) if (file !== 'README.md') page(file);
write('404.html', frame({ url: '/404', title: `Page not found · ${NAME}`, description: 'Page not found', body: '<main id="main" class="wrap lost"><h1>Page not found</h1><p><a href="/">Start page</a><a href="/docs/">Docs</a><a href="/tutorials/">Tutorials</a></p></main>' }));
for (const [file, { url }] of images) { mkdirSync(join(out, 'img'), { recursive: true }); cpSync(join(root, file), join(out, url)); }
write('sitemap.xml', `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n${[...pages.values()].sort().map((u) => `<url><loc>${ORIGIN}${u}</loc></url>`).join('\n')}\n</urlset>\n`);
write('robots.txt', `User-agent: *\nAllow: /\nSitemap: ${ORIGIN}/sitemap.xml\n`);

// ---- last check: every internal address in the finished pages exists -------
const ids = new Map([...written].map(([p, h]) => [p, new Set([...h.matchAll(/ id="([^"]+)"/g)].map((m) => m[1]))]));
for (const [p, h] of written) {
  for (const [, to] of h.matchAll(/ (?:href|src)="([^"]*)"/g)) {
    if (/^(https?:|mailto:)/.test(to)) continue;
    const [path, anchor] = to.replace(/&amp;/g, '&').split('#');
    const target = path === '' ? p : path.endsWith('/') ? `${path.slice(1)}index.html` : path.slice(1);
    if (!existsSync(join(out, target))) fail(p, `points to ${to}, which the build did not make`);
    else if (anchor && ids.has(target) && !ids.get(target).has(decodeURI(anchor))) fail(p, `points to ${to}, but there is no such heading`);
  }
  if (h.includes('\u2014')) fail(p, 'contains an em dash');
}
if (errors.length) { console.error([...new Set(errors)].map((e) => `error  ${e}`).join('\n')); process.exit(1); }
console.log(`${written.size} pages, ${images.size} images in ${out}`);
