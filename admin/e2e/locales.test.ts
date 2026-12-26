/**
 * M11 in a browser: a localized model's language switcher, starting a missing language as a copy,
 * each language's own draft and publish, a shared field, and the list's language filter and badges.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts, with its own models folder (one
 * localized tree) and the languages en and de. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 19_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

const DOCS = `kind: tree
title_field: title
slug_field: slug
localized: true
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
  owner: { type: string, x-cms-localized: false }
`;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  mkdirSync(join(dir, 'models'));
  writeFileSync(join(dir, 'models', 'docs.yaml'), DOCS);
  host = spawn(BIN, [`127.0.0.1:${PORT}`, join(dir, 'data'), join(dir, 'models'), 'en,de'], { stdio: ['ignore', 'pipe', 'inherit'] });
  await new Promise<void>((resolve, reject) => {
    host.once('error', reject);
    host.once('exit', (code) => reject(new Error(`host exited with ${code}`)));
    host.stdout!.on('data', (d: Buffer) => d.toString().includes('listening') && resolve());
  });
  browser = await chromium.launch();
});

afterAll(async () => {
  await browser?.close();
  host?.kill();
  rmSync(dir, { recursive: true, force: true });
});

/** A tab signed in as `user`, failing the test on any script error. */
async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await browser.newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const api = (page: Page, path: string) => page.request.get(`${ORIGIN}/cms/admin/api${path}`).then((r) => r.json());
const post = (page: Page, path: string, data: unknown) =>
  page.request.post(`${ORIGIN}/cms/admin/api${path}`, { data, headers: { 'x-cms-request': '1' } }).then((r) => r.json());
/** What visitors get of an entry in the default language. */
const published = (page: Page, id: string) => page.request.get(`${ORIGIN}/cms/api/v1/docs/${id}`).then(async (r) => (await r.json()).data);

test('each language: switch, copy a missing one, save and publish it alone, shared fields', async () => {
  const { page, done } = await signedIn('eli');
  const doc = await post(page, '/collections/docs/entries', { data: { title: 'Install', body: 'Run it.', owner: 'ops' } });
  expect(doc.locale).toBe('en');
  await post(page, `/collections/docs/entries/${doc.id}/publish`, {});

  // The English version, with a badge per language; German is missing.
  await page.goto(`${ORIGIN}/cms/admin/c/docs/${doc.id}`);
  const languages = page.getByRole('navigation', { name: 'Languages' });
  await expect.poll(() => languages.getByRole('link').allInnerTexts()).toEqual(['EN · Published', 'DE · Missing']);
  await expect.poll(() => page.getByLabel('Owner').inputValue()).toBe('ops');
  expect(await page.getByText('The same in every language').count()).toBe(1);

  // Switching to German offers a copy of the English version.
  await languages.getByRole('link', { name: 'DE · Missing' }).click();
  await page.waitForURL(/\?locale=de$/);
  await expect.poll(() => page.getByText('There is no German (de) version yet.').count()).toBe(1);
  expect(await page.getByRole('button', { name: 'Create draft' }).isVisible()).toBe(false);
  await page.getByRole('button', { name: 'Copy from English (en)' }).click();
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Install');
  await expect.poll(() => languages.getByRole('link').allInnerTexts()).toEqual(['EN · Published', 'DE · Draft']);

  // Translate and save: only the German draft changes; the shared owner changes in both.
  await page.getByLabel('Title').fill('Installieren');
  await page.getByLabel('Owner').fill('team');
  await page.getByRole('button', { name: 'Save draft' }).click();
  await expect.poll(async () => (await api(page, `/collections/docs/entries/${doc.id}?locale=de`)).data.title).toBe('Installieren');
  const en = await api(page, `/collections/docs/entries/${doc.id}`);
  expect(en.data.title).toBe('Install');
  expect(en.data.owner).toBe('team');

  // Publishing German puts the shared owner online in English, too; nothing else of English changes.
  expect((await published(page, doc.id)).owner).toBe('ops');
  await page.getByRole('button', { name: 'Publish' }).click();
  await expect.poll(() => languages.getByRole('link').allInnerTexts()).toEqual(['EN · Published', 'DE · Published']);
  expect(await published(page, doc.id)).toMatchObject({ title: 'Install', owner: 'team' });
  expect((await api(page, `/collections/docs/entries/${doc.id}?locale=de`)).status).toBe('published');

  // Back in English, the form shows the English version again.
  await languages.getByRole('link', { name: 'EN · Published' }).click();
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Install');
  done();
});

test('the list: a language filter, the default language where one is missing, and a badge per language', async () => {
  const { page, done } = await signedIn('eli');
  const only = await post(page, '/collections/docs/entries', { data: { title: 'Only English' } });
  await page.goto(`${ORIGIN}/cms/admin/c/docs?q=Only`);
  const row = page.getByRole('row').filter({ hasText: 'Only English' });
  await expect.poll(() => row.count()).toBe(1);
  expect(await row.innerText()).toContain('EN');

  // In German the entry still shows (in English), with German marked as missing.
  await page.getByLabel('Language').selectOption({ label: 'German (de)' });
  await page.waitForURL(/locale=de/);
  await expect.poll(() => row.count()).toBe(1);
  expect(await row.getByTitle('German (de): Missing').count()).toBe(1);

  // Its link opens the German version, which offers a copy.
  await row.getByRole('link', { name: 'Only English' }).click();
  await page.waitForURL(new RegExp(`/c/docs/${only.id}\\?locale=de$`));
  await expect.poll(() => page.getByRole('button', { name: 'Copy from English (en)' }).count()).toBe(1);
  done();
});

test('the tree is one for every language: untranslated pages are marked, a move moves every language', async () => {
  const { page, done } = await signedIn('eli');
  const handbook = await post(page, '/collections/docs/entries', { data: { title: 'Handbook' } });
  const intro = await post(page, '/collections/docs/entries', { data: { title: 'Intro' }, parent_id: handbook.id });
  await post(page, `/collections/docs/entries/${intro.id}/translations`, { locale: 'de' });

  await page.goto(`${ORIGIN}/cms/admin/c/docs?locale=de`);
  const item = (name: string) => page.locator('.cms-tree-row').filter({ has: page.getByRole('link', { name, exact: true }) });
  await expect.poll(() => item('Handbook').count()).toBe(1);
  expect(await item('Handbook').innerText()).toContain('Not translated · EN');
  expect(await item('Intro').innerText()).toContain('/handbook/intro');

  // Moving the German Intro to the top level moves the English one too.
  await page.getByRole('button', { name: 'Move Intro' }).click();
  const dialog = page.getByRole('dialog', { name: 'Move “Intro”' });
  await dialog.getByLabel('Parent page').selectOption({ label: 'Top level' });
  await dialog.getByRole('button', { name: 'Move', exact: true }).click();
  await expect.poll(async () => (await api(page, `/collections/docs/entries/${intro.id}`)).path).toBe('intro');
  expect((await api(page, `/collections/docs/entries/${intro.id}?locale=de`)).path).toBe('intro');
  done();
});
