/**
 * Comparing revisions and the "Recent changes" page in a browser.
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

test('compare any two revisions of an entry, without losing unsaved changes', async () => {
  const { page, done } = await signedIn('eli');
  const list = '/collections/pages/entries';
  const { id } = await write(page, 'post', list, { data: { title: 'Release', body: 'Tag the commit.\n\nTell the team on Monday.', tags: ['ops'] } });
  await write(page, 'patch', `${list}/${id}`, { data: { body: 'Tag the commit.\n\nTell the team on Friday.' }, message: 'New day' });
  await write(page, 'patch', `${list}/${id}`, { data: { tags: ['ops', 'howto'] } });
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}`);

  // What one save did. The first revision has nothing to compare with.
  await page.getByRole('button', { name: 'Changes in revision 2' }).click();
  expect(await page.getByRole('button', { name: 'Changes in revision 1' }).count()).toBe(0);
  const panel = page.getByRole('article', { name: 'What changed' });
  const body = panel.getByRole('group', { name: 'Changes to Body' });
  await expect.poll(() => body.locator('.cms-diff-del').innerText()).toContain('Tell the team on Monday.');
  expect(await body.locator('.cms-diff-del mark').allInnerTexts()).toEqual(['Monday']);
  expect(await body.locator('.cms-diff-add mark').allInnerTexts()).toEqual(['Friday']);
  expect(await panel.getByRole('group').count()).toBe(1);
  expect(new URL(page.url()).searchParams.get('compare')).toBe('2');

  // Two revisions apart, picked from the lists, with something typed in the form meanwhile.
  await page.getByLabel('Title').fill('Releases');
  await panel.getByRole('combobox', { name: /^To/ }).selectOption('3');
  await expect.poll(() => panel.getByRole('group').count()).toBe(2);
  expect(await panel.getByRole('group', { name: 'Changes to Tags' }).locator('.cms-diff-add').innerText()).toContain('howto');
  expect(new URL(page.url()).searchParams.get('compare')).toBe('1..3');
  await panel.getByRole('combobox', { name: /^From/ }).selectOption('3');
  await expect.poll(() => panel.getByText('These two revisions are the same.').isVisible()).toBe(true);
  await panel.getByRole('button', { name: 'Close' }).click();
  await expect.poll(() => panel.count()).toBe(0);
  expect(await page.getByLabel('Title').inputValue()).toBe('Releases');
  await page.getByRole('button', { name: 'Save draft' }).click();
  await expect.poll(() => page.getByRole('button', { name: 'Changes in revision 4' }).count()).toBe(1);

  // A revision that is not there.
  await page.goto(`${ORIGIN}/cms/admin/c/pages/${id}?compare=2..99`);
  await expect.poll(() => panel.getByText('One of these revisions is no longer kept.').isVisible()).toBe(true);
  done();
});

test('recent changes: who did what, linked to what changed, live', async () => {
  const { page, done } = await signedIn('ana');
  const list = '/collections/pages/entries';
  const { id } = await write(page, 'post', list, { data: { title: 'Lunch', body: 'At noon.' } });
  await write(page, 'patch', `${list}/${id}`, { data: { body: 'At one.' }, message: 'Later lunch' });
  const gone = await write(page, 'post', list, { data: { title: 'Old menu' } });
  await write(page, 'delete', `${list}/${gone.id}`);
  await write(page, 'put', '/singletons/settings', { data: { site_title: 'Wiki' } });

  await page.getByRole('navigation', { name: 'Content' }).getByRole('link', { name: 'Recent changes' }).click();
  const today = page.getByRole('region', { name: 'Today' });
  const row = (text: string) => today.getByRole('listitem').filter({ hasText: text });
  await expect.poll(() => row('Later lunch').count()).toBe(1);
  expect(await row('Later lunch').innerText()).toContain('Ana Admin edited this');
  // A deleted page keeps its name, without a link.
  expect(await row('Old menu').first().innerText()).toContain('Ana Admin deleted this');
  expect(await today.getByRole('link', { name: 'Old menu' }).count()).toBe(0);

  // Someone else's change appears by itself.
  const eli = await signedIn('eli');
  await write(eli.page, 'patch', `${list}/${id}`, { data: { title: 'Lunch break' } });
  await expect.poll(() => row('Eli Editor edited this').filter({ hasText: 'Lunch break' }).count()).toBe(1);

  // Only one collection.
  await page.getByLabel('Collection').selectOption({ label: 'Pages' });
  await expect.poll(() => today.getByText('Settings', { exact: true }).count()).toBe(0);
  expect(await row('Later lunch').count()).toBe(1);

  // To what the save changed.
  await row('Later lunch').getByRole('link', { name: 'What changed in Lunch break, revision 2' }).click();
  const panel = page.getByRole('article', { name: 'What changed' });
  await expect.poll(() => panel.locator('.cms-diff-add').innerText()).toContain('At one.');
  await expect.poll(() => panel.evaluate((e) => e.getBoundingClientRect().top < innerHeight)).toBe(true);
  done();
  eli.done();
});
