// Shows dist/ the way Cloudflare does: folders, the 404 page and the _headers file.
//   npm run serve -- 8080
import { createServer } from 'node:http';
import { existsSync, readFileSync, statSync } from 'node:fs';
import { extname, join, normalize } from 'node:path';
const dist = join(import.meta.dirname, 'dist');
const port = Number(process.argv[2] ?? 8080);
const types = { '.html': 'text/html; charset=utf-8', '.css': 'text/css', '.js': 'text/javascript', '.svg': 'image/svg+xml', '.png': 'image/png', '.webp': 'image/webp', '.woff2': 'font/woff2', '.xml': 'application/xml', '.txt': 'text/plain' };
const rules = readFileSync(join(dist, '_headers'), 'utf8').trim().split(/\n\n/).map((b) => {
  const [path, ...lines] = b.split('\n');
  return { prefix: path.replace('*', ''), headers: lines.map((l) => [l.slice(0, l.indexOf(':')).trim(), l.slice(l.indexOf(':') + 1).trim()]) };
});
createServer((req, res) => {
  const path = normalize(decodeURIComponent(new URL(req.url, 'http://x').pathname));
  let file = join(dist, path);
  if (existsSync(file) && statSync(file).isDirectory()) {
    if (!path.endsWith('/')) { res.writeHead(307, { Location: `${path}/` }); return res.end(); }
    file = join(file, 'index.html');
  }
  const found = existsSync(file) && !path.startsWith('/_');
  for (const r of rules) if (path.startsWith(r.prefix)) for (const [k, v] of r.headers) res.setHeader(k, v);
  if (!found) file = join(dist, '404.html');
  res.writeHead(found ? 200 : 404, { 'Content-Type': types[extname(file)] ?? 'application/octet-stream' });
  res.end(readFileSync(file));
}).listen(port, '127.0.0.1', () => console.log(`http://localhost:${port}`));
