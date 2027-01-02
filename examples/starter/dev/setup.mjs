// `npm run setup`: starts hazel in Docker and, the first time, puts in the content type "Posts" with three posts.
// It is safe to run again: what is in hazel already stays as it is.
import { execFileSync } from 'node:child_process';
import { readFile, writeFile } from 'node:fs/promises';

const HAZEL = 'http://127.0.0.1:8080';
const content = (name, encoding) => readFile(new URL(`../content/${name}`, import.meta.url), encoding);

function docker(args, stdio = 'inherit') {
  try {
    return execFileSync('docker', ['compose', ...args], { stdio, encoding: 'utf8' });
  } catch (error) {
    console.error(`${error.stderr ?? ''}\n"docker compose ${args[0]}" failed. If nothing above says why: is Docker installed and running?`);
    process.exit(1);
  }
}

async function ready() {
  for (let tries = 0; tries < 120; tries++) {
    const answer = await fetch(`${HAZEL}/api/v1/openapi.json`).catch(() => null);
    if (answer?.ok) return;
    await new Promise((done) => setTimeout(done, 500));
  }
  console.error('hazel does not answer. Its log says why: docker compose logs cms');
  process.exit(1);
}

/** One request to hazel's admin API. */
async function send(key, method, path, body) {
  const form = body instanceof FormData;
  const response = await fetch(HAZEL + path, {
    method,
    headers: { authorization: `Bearer ${key}`, ...(form ? {} : { 'content-type': 'application/json' }) },
    body: form ? body : JSON.stringify(body),
  });
  if (!response.ok) throw new Error(`${method} ${path}: ${response.status} ${await response.text()}`);
  return response.json();
}

docker(['up', '--detach']);
await ready();

const { paths } = await (await fetch(`${HAZEL}/api/v1/openapi.json`)).json();
if (!Object.keys(paths).includes('/api/v1/posts')) {
  // A key for this script. You can revoke it in the admin, under Admin, API keys.
  const scopes = ['manage:models', 'write:*'].flatMap((scope) => ['--scope', scope]);
  const made = docker(['exec', '-T', 'cms', 'hazel-cms', 'api-key', 'create', '--name', 'starter setup', ...scopes], 'pipe');
  const key = /^hazel_\S+$/m.exec(made)[0];

  await send(key, 'PUT', '/admin/api/models/posts', JSON.parse(await content('posts-type.json', 'utf8')));
  for (const { cover, ...data } of JSON.parse(await content('posts.json', 'utf8'))) {
    if (cover) {
      const form = new FormData();
      form.set('file', new Blob([await content(cover.file)]), cover.file);
      form.set('alt', cover.alt);
      data.cover = (await send(key, 'POST', '/admin/api/media', form)).id;
    }
    await send(key, 'POST', '/admin/api/collections/posts/entries?publish=true', { data });
  }
  console.log('Added the content type "Posts" with three posts.');
}

// What the pages are checked against. `npm run dev` keeps it up to date from here on (dev/hazel-spec.ts).
const spec = await (await fetch(`${HAZEL}/api/v1/openapi.json`)).json();
await writeFile(new URL('../specs/hazel.json', import.meta.url), JSON.stringify(spec, null, 2) + '\n');

console.log(`
hazel is running. Now start the site:

  npm run dev

  http://localhost:5173          your site
  http://localhost:5173/admin/   where you write (press "This computer" to sign in)
`);
