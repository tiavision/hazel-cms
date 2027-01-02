/**
 * API keys in a browser: an admin makes a key, sees it once, it may do what was ticked and no more, and
 * nothing once it is revoked. Runs against the host example like editor.test.ts (build it first).
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 31_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const API = `${ORIGIN}/cms/admin/api`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-keys-'));
  host = spawn(BIN, [`127.0.0.1:${PORT}`, dir], { stdio: ['ignore', 'pipe', 'inherit'] });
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
  const context = await browser.newContext({ permissions: ['clipboard-read', 'clipboard-write'] });
  const page = await context.newPage();
  page.setDefaultTimeout(8000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

/** A request with a key only, as a program sends it: no cookies. */
const asKey = (key: string, path: string, method = 'GET', body?: object) =>
  fetch(`${API}${path}`, { method, headers: { authorization: `Bearer ${key}`, 'content-type': 'application/json' }, body: body && JSON.stringify(body) });

test('an admin makes a key for drafts, uses it and revokes it', async () => {
  const { page, done } = await signedIn('ana');
  await page.getByRole('navigation').getByRole('link', { name: 'API keys' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/keys`);
  await expect.poll(() => page.getByText('No API keys yet.').count()).toBe(1);

  await page.getByRole('button', { name: 'New API key' }).click();
  const dialog = page.getByRole('dialog', { name: 'New API key' });
  await dialog.getByLabel('Name').fill('Agent');
  // A key that may do nothing is not made.
  await dialog.getByRole('button', { name: 'Create key' }).click();
  await expect.poll(() => dialog.getByRole('alert').innerText()).toContain('Choose at least one thing');
  expect(await dialog.getByLabel('Name').inputValue()).toBe('Agent');
  const pages = dialog.getByRole('combobox', { name: 'Pages', exact: true });
  expect(await pages.count()).toBe(1);
  // With everything chosen, the single collections are out of the way.
  await dialog.getByRole('combobox', { name: 'All content and files' }).selectOption('Change and publish');
  await expect.poll(() => pages.count()).toBe(0);
  await dialog.getByRole('combobox', { name: 'All content and files' }).selectOption('Nothing');
  await pages.selectOption('Save drafts');
  await dialog.getByRole('button', { name: 'Create key' }).click();

  const shown = page.getByLabel('API key', { exact: true });
  await expect.poll(() => shown.count()).toBe(1);
  const key = await shown.inputValue();
  expect(key).toMatch(/^hazel_[a-z0-9]{10}_/);
  await page.getByRole('button', { name: 'Copy key' }).click();
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe(key);
  const row = page.getByRole('row', { name: /Agent/ });
  await expect.poll(() => row.count()).toBe(1);
  expect(await row.innerText()).toMatch(/Save drafts: Pages\s+Never/);
  await page.getByRole('button', { name: 'Done' }).click();
  await expect.poll(() => shown.count()).toBe(0);

  const made = await asKey(key, '/collections/pages/entries', 'POST', { data: { title: 'By agent' } });
  expect(made.status).toBe(201);
  const { id } = (await made.json()) as { id: string };
  expect((await asKey(key, `/collections/pages/entries/${id}/publish`, 'POST')).status).toBe(403);
  await page.reload();
  await expect.poll(async () => (await row.innerText()).includes('Never')).toBe(false);
  expect(await page.content()).not.toContain(key);

  // Saying no keeps it.
  page.once('dialog', (d) => void d.dismiss());
  await row.getByRole('button', { name: 'Revoke Agent' }).click();
  expect((await asKey(key, '/me')).status).toBe(200);
  page.once('dialog', (d) => void d.accept());
  await row.getByRole('button', { name: 'Revoke Agent' }).click();
  await expect.poll(() => page.getByText('“Agent” was revoked.').count()).toBe(1);
  await expect.poll(() => row.count()).toBe(0);
  expect((await asKey(key, '/me')).status).toBe(401);
  await page.getByText('Revoked keys (1)').click();
  expect(await page.getByRole('list', { name: 'Revoked keys' }).innerText()).toContain('Agent');
  done();
});

test('a key that may only comment', async () => {
  const { page, done } = await signedIn('ana');
  await page.goto(`${ORIGIN}/cms/admin/keys`);
  await page.getByRole('button', { name: 'New API key' }).click();
  const dialog = page.getByRole('dialog', { name: 'New API key' });
  await dialog.getByLabel('Name').fill('Reviewer');
  await dialog.getByRole('combobox', { name: 'Pages', exact: true }).selectOption('Read and comment');
  await dialog.getByRole('button', { name: 'Create key' }).click();
  const row = page.getByRole('row', { name: /Reviewer/ });
  await expect.poll(() => row.count()).toBe(1);
  expect(await row.innerText()).toContain('Read and comment: Pages');
  const key = await page.getByLabel('API key', { exact: true }).inputValue();
  expect((await asKey(key, '/collections/pages/entries')).status).toBe(200);
  expect((await asKey(key, '/collections/pages/entries', 'POST', { data: { title: 'No' } })).status).toBe(403);
  done();
});

test('API keys are for admins only', async () => {
  const { page, done } = await signedIn('eli');
  await expect.poll(() => page.getByRole('navigation').getByRole('link', { name: 'Media' }).count()).toBe(1);
  expect(await page.getByRole('navigation').getByRole('link', { name: 'API keys' }).count()).toBe(0);
  await page.goto(`${ORIGIN}/cms/admin/keys`);
  await expect.poll(() => page.getByText('Only admins can see and make API keys.').count()).toBe(1);
  expect(await page.getByRole('button', { name: 'New API key' }).count()).toBe(0);
  done();
});
