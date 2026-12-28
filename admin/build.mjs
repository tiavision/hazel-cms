// Builds the admin once per language into crates/hazel-cms-http/admin-dist: the pages in a folder per language (en/, de/),
// and one assets/ with what these need (most of it is the same for both). The server picks the page by the browser's
// language.
import { spawn } from 'node:child_process';
import { cp, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';

const root = import.meta.dirname;
const to = resolve(root, '../crates/hazel-cms-http/admin-dist');
const LANGUAGES = ['en', 'de'];
/** Out of sight of temper, which looks at every stylesheet in the folder. */
const part = (l) => resolve(root, `node_modules/.cache/admin-${l}`);

/** sinter suggests pages at addresses of their own (`/de/…`), which the admin doesn't have on purpose. */
const known = /^sinter: the content module declares languages .*`localePrefix` is off/;

async function build(language) {
  const vite = spawn(process.execPath, [resolve(root, 'node_modules/vite/bin/vite.js'), 'build', '--logLevel', 'warn', '--outDir', part(language), '--emptyOutDir'], {
    cwd: root,
    env: { ...process.env, ADMIN_LANGUAGE: language },
  });
  let said = '';
  for (const s of [vite.stdout, vite.stderr]) s.setEncoding('utf8').on('data', (d) => (said += d));
  const code = await new Promise((ok) => vite.on('close', ok));
  said = said.split('\n').filter((l) => !known.test(l)).join('\n').trim();
  if (said) console.error(said);
  if (code) throw new Error(`the admin in "${language}" could not be built`);
}

// One after the other: vite lets a project have one build at a time.
for (const l of LANGUAGES) await build(l);
const redirects = await Promise.all(LANGUAGES.map((l) => readFile(resolve(part(l), '_redirects'), 'utf8')));
if (new Set(redirects).size != 1) throw new Error('the languages differ in their addresses (_redirects)');
await rm(to, { recursive: true, force: true });
for (const l of LANGUAGES) {
  for (const f of await readdir(part(l))) await cp(resolve(part(l), f), f.endsWith('.html') ? resolve(to, l, f) : resolve(to, f), { recursive: true });
  await rm(part(l), { recursive: true });
}
await writeFile(resolve(to, '_redirects'), redirects[0]);
