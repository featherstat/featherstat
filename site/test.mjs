// The build must stop on a broken link. Tries it on a copy of the content.
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
const root = join(import.meta.dirname, '..');
const tmp = mkdtempSync(join(tmpdir(), 'featherstat-site-'));
const copy = () => { for (const p of ['README.md', 'CHANGELOG.md', 'LICENSE', 'SECURITY.md', 'docs', 'deploy', 'tools', 'tracker/README.md', 'web/README.md', 'web/src/styles/tokens.css']) cpSync(join(root, p), join(tmp, p), { recursive: true }); };
const build = () => spawnSync(process.execPath, [join(import.meta.dirname, 'build.mjs')], { env: { ...process.env, SITE_ROOT: tmp, SITE_OUT: join(tmp, 'dist') }, encoding: 'utf8' });
let bad = 0;
function check(name, file, change, expected) {
  copy();
  if (file) writeFileSync(join(tmp, file), change(readFileSync(join(root, file), 'utf8')));
  const r = build();
  const ok = expected ? r.status === 1 && r.stderr.includes(expected) : r.status === 0;
  if (!ok) bad++;
  console.log(`${ok ? 'ok  ' : 'FAIL'}  ${name}${ok ? '' : `\n${r.stdout}${r.stderr}`}`);
}
check('the content as it is builds');
check('a missing file stops the build', 'README.md', (s) => `${s}\n[x](docs/NOTHING.md)\n`, 'link to a file that does not exist: docs/NOTHING.md');
check('a missing heading stops the build', 'docs/SETTINGS.md', (s) => `${s}\n[x](API.md#nothing)\n`, 'link to a heading that does not exist: API.md#nothing');
check('a missing picture stops the build', 'docs/tutorials/05-dashboard.md', (s) => s.replace('widget-dark', 'gone-dark'), 'image not found');
check('a missing landing section stops the build', 'README.md', (s) => s.replace('## Privacy', '## Something'), 'needs a section "## Privacy"');
rmSync(tmp, { recursive: true, force: true });
process.exit(bad ? 1 : 0);
