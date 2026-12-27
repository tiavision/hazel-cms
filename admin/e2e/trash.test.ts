/**
 * Deleting an entry, and getting it back from the trash, in a browser.
 *
 * Runs against crates/hazel-cms/examples/host.rs like editor.test.ts. Build it first:
 *   cargo build -p hazel-cms --example host && npm run e2e
 */
import { spawn, type ChildProcess } from 'node:child_process';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterAll, beforeAll, expect, test } from 'vitest';
import { chromium, type Browser, type Page } from 'playwright';

const BIN = join(import.meta.dirname, '../../target/debug/examples/host');
const PORT = 23_000 + Math.floor(Math.random() * 1000);
const ORIGIN = `http://127.0.0.1:${PORT}`;
let host: ChildProcess;
let browser: Browser;
let dir: string;

beforeAll(async () => {
  dir = mkdtempSync(join(tmpdir(), 'hazel-cms-e2e-'));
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

/** A tab of a browser profile of its own, signed in as `user`; `done` fails the test on any script error. */
async function signedIn(user: string): Promise<{ page: Page; done: () => void }> {
  const page = await (await browser.newContext()).newPage();
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  // Something the admin's Content-Security-Policy refused.
  page.on('console', (m) => void (/Content Security Policy/.test(m.text()) && errors.push(m.text())));
  await page.goto(`${ORIGIN}/login?as=${user}`);
  await page.waitForURL(`${ORIGIN}/cms/admin/`);
  return { page, done: () => expect(errors).toEqual([]) };
}

const write = (page: Page, method: 'post' | 'patch' | 'put' | 'delete', path: string, data?: unknown) =>
  page.request[method](`${ORIGIN}/cms/admin/api${path}`, { data, headers: { 'x-cms-request': '1' } }).then((r) => (r.status() == 204 ? null : r.json()));

test('a deleted page comes back from the trash with its history', async () => {
  const { page, done } = await signedIn('eli');
  const list = '/collections/pages/entries';
  const { id } = await write(page, 'post', list, { data: { title: 'Release', body: 'Tag the commit.' } });
  await write(page, 'patch', `${list}/${id}`, { data: { body: 'Tag the commit, then tell the team.' }, message: 'Tell them' });
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);

  let asked = '';
  page.on('dialog', (d) => ((asked = d.message()), void d.accept()));
  await page.getByRole('button', { name: 'Delete', exact: true }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/c/pages`);
  expect(asked).toBe('Delete “Release”? You can restore it from the trash.');

  await page.getByRole('button', { name: 'Trash', exact: true }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/trash/pages`);
  const items = page.getByRole('list', { name: 'Deleted entries' }).getByRole('listitem');
  await expect.poll(() => items.count()).toBe(1);
  expect(await items.innerText()).toMatch(/Release[\s\S]*Deleted by .*kept for 30 more days/);

  await items.getByRole('button', { name: 'Restore Release' }).click();
  await expect.poll(() => page.getByText('The trash is empty.').isVisible()).toBe(true);
  await page.getByRole('status').getByRole('link', { name: 'Release' }).click();
  await page.waitForURL(`${ORIGIN}/cms/admin/c/pages/${id}`);
  await expect.poll(() => page.getByLabel('Title').inputValue()).toBe('Release');
  // The history: both versions from before, and the restoring.
  await expect.poll(() => page.getByRole('button', { name: 'Changes in revision 3' }).count()).toBe(1);
  expect(await page.getByRole('button', { name: 'Changes in revision 2' }).count()).toBe(1);
  expect(await page.getByText('Restored from the trash').count()).toBeGreaterThan(0);
  done();
});

test('deleting for good, and what someone else deletes meanwhile', async () => {
  const { page, done } = await signedIn('eli');
  const list = '/collections/pages/entries';
  const one = await write(page, 'post', list, { data: { title: 'One' } });
  const two = await write(page, 'post', list, { data: { title: 'Two' } });
  await write(page, 'delete', `${list}/${one.id}`);
  await page.goto(`${ORIGIN}/cms/admin/trash/pages`);
  const items = page.getByRole('list', { name: 'Deleted entries' }).getByRole('listitem');
  await expect.poll(() => items.count()).toBe(1);
  await write(page, 'delete', `${list}/${two.id}`);
  await expect.poll(() => items.count()).toBe(2);

  let asked = '';
  page.on('dialog', (d) => ((asked = d.message()), void d.accept()));
  await items.getByRole('button', { name: 'Delete One for good' }).click();
  await expect.poll(() => items.count()).toBe(1);
  expect(asked).toContain('This cannot be undone.');
  expect(await page.getByText('“One” was deleted for good.').isVisible()).toBe(true);
  expect(await items.innerText()).toContain('Two');
  done();
});

test('a viewer has no trash', async () => {
  const { page, done } = await signedIn('vi');
  await page.goto(`${ORIGIN}/cms/admin/c/pages`);
  await expect.poll(() => page.getByRole('heading', { level: 1 }).innerText()).not.toBe('Loading…');
  expect(await page.getByText('Trash', { exact: true }).count()).toBe(0);
  done();
});
