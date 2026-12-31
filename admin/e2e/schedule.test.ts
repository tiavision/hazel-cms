/**
 * M14 in a browser: the Preview button opens the site's preview page with a working token, the
 * schedule dialog sets and clears a scheduled publish, the list filters scheduled entries, and
 * saving a scheduled draft asks whether to keep the schedule.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts, with its own models folder.
 * Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 17_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

// The preview page is the public API itself, so the test can read what it serves.
const NEWS = `kind: tree
title_field: title
slug_field: slug
x-cms-preview-url: ${ORIGIN}/cms/api/v1/news/by-path?path={path}
fields:
  title: { type: string, minLength: 1, required: true }
  slug: { type: string }
  body: { type: string, x-cms-widget: markdown }
`;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
  mkdirSync(join(dir, 'models'));
  writeFileSync(join(dir, 'models', 'news.yaml'), NEWS);
  host = spawn(BIN, [`127.0.0.1:${PORT}`, join(dir, 'data'), join(dir, 'models')], { stdio: ['ignore', 'pipe', 'inherit'] });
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

test('Preview opens the draft on the site', async () => {
  const { page, done } = await signedIn('eli');
  const item = await post(page, '/collections/news/entries', { data: { title: 'Launch', body: 'Not yet public.' } });
  await page.goto(`${ORIGIN}/cms/admin/c/news/${item.id}`);
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Launch');
  const [tab] = await Promise.all([page.context().waitForEvent('page'), page.getByRole('button', { name: 'Preview' }).click()]);
  await tab.waitForURL(/preview=/);
  expect(tab.url()).toContain('path=launch');
  expect(await tab.textContent('body')).toContain('Not yet public.');
  await tab.close();
  done();
});

test('Schedule: set a publish time, see it in the list, keep or cancel it after a save', async () => {
  const { page, done } = await signedIn('eli');
  const item = await post(page, '/collections/news/entries', { data: { title: 'Holidays' } });
  await page.goto(`${ORIGIN}/cms/admin/c/news/${item.id}`);
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Holidays');

  await page.getByRole('button', { name: 'Schedule…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Schedule' });
  await dialog.getByLabel('Publish at', { exact: true }).fill('2030-12-24T09:00');
  await dialog.getByRole('button', { name: 'Save schedule' }).click();
  await expect.poll(async () => (await api(page, `/collections/news/entries/${item.id}`)).publish_at).not.toBeNull();
  await expect.poll(() => page.getByText(/^Publishes /).count()).toBe(1);

  // Saving the draft asks whether to keep the schedule; cancelling it clears the publish.
  await page.getByRole('textbox', { name: 'Body' }).fill('Closed on the 24th.');
  await page.getByRole('button', { name: 'Save draft' }).click();
  await expect.poll(() => page.getByText('The draft you just saved is what will be published then.').count()).toBe(1);
  await page.getByRole('button', { name: 'Cancel the scheduled publish' }).click();
  await expect.poll(async () => (await api(page, `/collections/news/entries/${item.id}`)).publish_at).toBeNull();
  await expect.poll(() => page.getByText(/^Publishes /).count()).toBe(0);

  // The list's "Scheduled" filter.
  await page.getByRole('button', { name: 'Schedule…' }).click();
  await dialog.getByLabel('Unpublish at', { exact: true }).fill('2031-01-07T09:00');
  await dialog.getByRole('button', { name: 'Save schedule' }).click();
  await expect.poll(() => page.getByText(/^Unpublishes /).count()).toBe(1);
  await page.goto(`${ORIGIN}/cms/admin/c/news?status=scheduled`);
  const row = page.getByRole('row').filter({ hasText: 'Holidays' });
  await expect.poll(() => row.count()).toBe(1);
  expect(await row.innerText()).toContain('Unpublishes');
  done();
});

test('A scheduled publish that cannot happen says so in the list and on the page', async () => {
  const { page, done } = await signedIn('eli');
  const first = await post(page, '/collections/news/entries', { data: { title: 'Opening', slug: 'opening' } });
  await post(page, `/collections/news/entries/${first.id}/publish`, {});
  const url = `${ORIGIN}/cms/admin/api/collections/news/entries`;
  const headers = { 'x-cms-request': '1' };
  await page.request.patch(`${url}/${first.id}`, { data: { data: { slug: 'old-opening' } }, headers });
  // Its address is taken by what is published there.
  const item = await post(page, '/collections/news/entries', { data: { title: 'New opening', slug: 'opening' } });
  await page.request.put(`${url}/${item.id}/schedule`, { data: { publish_at: new Date(Date.now() - 1000).toISOString() }, headers });
  // (the host looks every 30 seconds)
  await expect.poll(async () => (await api(page, `/collections/news/entries/${item.id}`)).schedule_failed?.op, { timeout: 40_000 }).toBe('publish');

  await page.goto(`${ORIGIN}/cms/admin/c/news?status=scheduled`);
  const row = page.getByRole('row').filter({ hasText: 'New opening' });
  await expect.poll(() => row.getByText('Schedule failed').count()).toBe(1);
  await page.goto(`${ORIGIN}/cms/admin/c/news/${item.id}`);
  await page.getByText(/^Not published on .* as planned: another page under the same parent already uses this slug/).waitFor();
  done();
}, 60_000);
