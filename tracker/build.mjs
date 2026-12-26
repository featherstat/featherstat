#!/usr/bin/env node
// Builds tracker/dist/t.js (the file the Rust server embeds) from
// tracker/src/featherstat.js. Uses a locally installed esbuild when there is
// one (`npm install` in tracker/), otherwise `npx esbuild` — nothing global.
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { gzipSync, brotliCompressSync } from 'node:zlib';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const src = join(here, 'src', 'featherstat.js');
const out = join(here, 'dist', 't.js');
const ESBUILD = 'esbuild@0.24.2';
const options = { minify: true, target: 'es2017', legalComments: 'none', charset: 'utf8' };

const source = readFileSync(src, 'utf8');
let code;
try {
  const esbuild = await import('esbuild');
  code = (await esbuild.transform(source, options)).code;
} catch {
  code = execFileSync('npx', ['--yes', ESBUILD, '--minify', `--target=${options.target}`,
    '--legal-comments=none', '--charset=utf8'], { input: source, encoding: 'utf8', cwd: here });
}

mkdirSync(dirname(out), { recursive: true });
writeFileSync(out, code.trim() + '\n');

const min = readFileSync(out);
const size = (n) => `${n} B (${(n / 1024).toFixed(2)} KB)`;
console.log(`source  ${size(Buffer.byteLength(source))}`);
console.log(`min     ${size(min.length)}`);
console.log(`gzip    ${size(gzipSync(min, { level: 9 }).length)}`);
console.log(`brotli  ${size(brotliCompressSync(min).length)}`);
